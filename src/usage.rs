// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Privacy-first local token usage reader and incremental `(dev, ino)` cache.
//!
//! Reads strictly numeric token counts, timestamps, event types, and sanitized
//! model names from local provider JSONL logs:
//! - Claude Code: `~/.claude/projects/**/*.jsonl` (including `subagents/*.jsonl`) — verified on disk.
//! - Codex CLI: `~/.codex/sessions/**/*.jsonl` and `~/.codex/archived_sessions/**/*.jsonl` —
//!   implemented from the upstream `openai/codex` rollout schema; not verified against live
//!   Codex files on this machine.
//! - Antigravity: `~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl` and
//!   `~/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript.jsonl` — verified on disk
//!   (`CHECKPOINT` entries are distinct compaction API calls and add to `PLANNER_RESPONSE` counts).
//!
//! Prompt text, chat contents, tool outputs, file paths, project/folder names,
//! and credentials are never stored, cached, logged, or emitted. Cache entries
//! in `~/.local/share/espial/usage-cache.json` (`0600`) are keyed strictly by
//! `"<dev>:<ino>"`.

use crate::pricing::{self, PricingTable};
use crate::util;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const CACHE_SCHEMA_VERSION: u32 = 1;
pub const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_BYTES_PER_FILE_SCAN: u64 = 128 * 1024 * 1024;
const MAX_FILES_PER_PROVIDER: usize = 5_000;
const MAX_CLAUDE_DEDUP_ENTRIES: usize = 64;
const MAX_MODEL_LEN: usize = 80;
const CLAUDE_MAX_DEPTH: usize = 4;
const CODEX_MAX_DEPTH: usize = 5;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum UsageProvider {
    Claude,
    Codex,
    Antigravity,
}

impl UsageProvider {
    pub const fn name(self) -> &'static str {
        match self {
            UsageProvider::Claude => "claude",
            UsageProvider::Codex => "codex",
            UsageProvider::Antigravity => "antigravity",
        }
    }

    pub fn parse(s: &str) -> Option<UsageProvider> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(UsageProvider::Claude),
            "codex" => Some(UsageProvider::Codex),
            "antigravity" => Some(UsageProvider::Antigravity),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenCounts {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub requests: u64,
}

impl TokenCounts {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    pub fn add_assign(&mut self, other: TokenCounts) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.requests = self.requests.saturating_add(other.requests);
    }

    pub fn max_tokens(self, other: TokenCounts) -> TokenCounts {
        TokenCounts {
            input: self.input.max(other.input),
            output: self.output.max(other.output),
            cache_read: self.cache_read.max(other.cache_read),
            cache_write: self.cache_write.max(other.cache_write),
            requests: self.requests,
        }
    }

    pub fn token_delta_from(self, prev: TokenCounts) -> TokenCounts {
        TokenCounts {
            input: self.input.saturating_sub(prev.input),
            output: self.output.saturating_sub(prev.output),
            cache_read: self.cache_read.saturating_sub(prev.cache_read),
            cache_write: self.cache_write.saturating_sub(prev.cache_write),
            requests: 0,
        }
    }

    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let total_in = self
            .input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write);
        if total_in == 0 {
            None
        } else {
            Some(self.cache_read as f64 / total_in as f64)
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DailyModelBucket {
    pub date: String,
    pub model: String,
    pub counts: TokenCounts,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct CodexTotal {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl CodexTotal {
    fn is_zero(&self) -> bool {
        self.input_tokens == 0
            && self.cached_input_tokens == 0
            && self.output_tokens == 0
            && self.reasoning_output_tokens == 0
            && self.total_tokens == 0
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct CodexFileState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_total: Option<CodexTotal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<CodexTotal>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ClaudeSeenMsg {
    pub id_hash: u64,
    pub date: String,
    pub model: String,
    pub counts: TokenCounts,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ClaudeDedupState {
    #[serde(default)]
    pub recent: Vec<ClaudeSeenMsg>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CachedFile {
    pub dev: u64,
    pub ino: u64,
    pub provider: UsageProvider,
    pub offset: u64,
    pub size: u64,
    pub mtime_secs: i64,
    #[serde(default)]
    pub buckets: Vec<DailyModelBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_dedup: Option<ClaudeDedupState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_state: Option<CodexFileState>,
}

impl CachedFile {
    fn new(dev: u64, ino: u64, provider: UsageProvider) -> Self {
        Self {
            dev,
            ino,
            provider,
            offset: 0,
            size: 0,
            mtime_secs: 0,
            buckets: Vec::new(),
            claude_dedup: None,
            codex_state: None,
        }
    }

    fn reset(&mut self, provider: UsageProvider) {
        self.provider = provider;
        self.offset = 0;
        self.size = 0;
        self.mtime_secs = 0;
        self.buckets.clear();
        self.claude_dedup = None;
        self.codex_state = None;
    }

    fn add_to_bucket(&mut self, date: &str, model: &str, counts: TokenCounts) {
        if let Some(b) = self
            .buckets
            .iter_mut()
            .find(|b| b.date == date && b.model == model)
        {
            b.counts.add_assign(counts);
        } else {
            self.buckets.push(DailyModelBucket {
                date: date.to_string(),
                model: model.to_string(),
                counts,
            });
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    #[serde(default)]
    pub malformed_lines: u64,
    #[serde(default)]
    pub oversized_lines: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UsageCache {
    pub schema_version: u32,
    pub updated_at: i64,
    #[serde(default)]
    pub files: BTreeMap<String, CachedFile>,
    #[serde(default)]
    pub stats: CacheStats,
}

impl UsageCache {
    fn empty(now: i64) -> Self {
        Self {
            schema_version: CACHE_SCHEMA_VERSION,
            updated_at: now,
            files: BTreeMap::new(),
            stats: CacheStats::default(),
        }
    }
}

pub struct UsageSources {
    pub claude_roots: Vec<PathBuf>,
    pub codex_roots: Vec<PathBuf>,
    pub antigravity_roots: Vec<PathBuf>,
}

impl UsageSources {
    pub fn default_for_home(home: &Path) -> Self {
        Self {
            claude_roots: vec![home.join(".claude/projects")],
            codex_roots: vec![
                home.join(".codex/sessions"),
                home.join(".codex/archived_sessions"),
            ],
            antigravity_roots: vec![
                home.join(".gemini/antigravity/brain"),
                home.join(".gemini/antigravity-cli/brain"),
            ],
        }
    }
}

pub fn cache_path() -> PathBuf {
    util::data_dir().join("usage-cache.json")
}

pub fn lock_path() -> PathBuf {
    util::data_dir().join("usage.lock")
}

/// Strictly validate and normalize a model name for safe storage and display.
/// Allows ASCII `[A-Za-z0-9._:-]` plus at most one `/` separator, starting with
/// ASCII alphanumeric, up to 80 characters. Rejects `<synthetic>`, `..`, `@`, and
/// path-like strings.
pub fn sanitize_model_name(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > MAX_MODEL_LEN || s.eq_ignore_ascii_case("<synthetic>") {
        return None;
    }
    let bytes = s.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return None;
    }
    if s.contains("..") || s.starts_with('/') || s.ends_with('/') {
        return None;
    }
    let mut slashes = 0usize;
    for &b in bytes {
        if b == b'/' {
            slashes += 1;
            if slashes > 1 {
                return None;
            }
        } else if !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':')) {
            return None;
        }
    }
    if let Some((left, right)) = s.split_once('/') {
        if left.is_empty() || right.is_empty() || !right.as_bytes()[0].is_ascii_alphanumeric() {
            return None;
        }
    }
    Some(s.to_string())
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Open a regular non-symlink file and verify `(dev, ino)` matches `symlink_metadata`.
fn open_regular_no_symlink(path: &Path) -> Option<(File, fs::Metadata)> {
    let sym = fs::symlink_metadata(path).ok()?;
    if !sym.file_type().is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.dev() != sym.dev() || meta.ino() != sym.ino() {
        return None;
    }
    Some((file, meta))
}

/// Read `~/.local/share/espial/usage-cache.json` without creating or mutating files.
/// Rejects symlinks, non-regular files, oversized files, corrupt JSON, and unknown schema versions.
pub fn load_cache_readonly(path: &Path) -> Option<UsageCache> {
    let (file, meta) = open_regular_no_symlink(path)?;
    if meta.len() > MAX_CACHE_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    file.take(MAX_CACHE_BYTES + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_CACHE_BYTES {
        return None;
    }
    let cache: UsageCache = serde_json::from_slice(&buf).ok()?;
    if cache.schema_version != CACHE_SCHEMA_VERSION {
        return None;
    }
    Some(cache)
}

pub fn refresh_default(now: i64) -> Result<UsageCache, String> {
    let sources = UsageSources::default_for_home(&util::home());
    refresh_cache_at(&cache_path(), &lock_path(), &sources, now, false)
}

pub fn refresh_default_if_stale(min_age_secs: i64, now: i64) {
    let cp = cache_path();
    if let Some(existing) = load_cache_readonly(&cp) {
        if now >= existing.updated_at && now - existing.updated_at < min_age_secs {
            return;
        }
    }
    let sources = UsageSources::default_for_home(&util::home());
    let _ = refresh_cache_at(&cp, &lock_path(), &sources, now, true);
}

pub fn refresh_cache_at(
    cache_path: &Path,
    lock_path: &Path,
    sources: &UsageSources,
    now: i64,
    non_blocking_lock: bool,
) -> Result<UsageCache, String> {
    if let Some(dir) = lock_path.parent() {
        let owned = [util::config_dir(), util::data_dir()];
        if owned.iter().any(|r| dir.starts_with(r)) {
            util::mkdir_private(dir).map_err(|e| format!("{}: {e}", util::tilde(dir)))?;
        } else {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
    }
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path)
        .map_err(|e| format!("opening usage lock: {e}"))?;
    if lock.try_lock().is_err() {
        if non_blocking_lock {
            return Ok(load_cache_readonly(cache_path).unwrap_or_else(|| UsageCache::empty(now)));
        }
        lock.lock()
            .map_err(|e| format!("locking usage cache: {e}"))?;
    }

    let existed = cache_path.is_file();
    let mut cache = load_cache_readonly(cache_path).unwrap_or_else(|| UsageCache::empty(now));
    let mut dirty = !existed;
    let mut seen_keys: HashSet<String> = HashSet::new();

    let mut discovered: Vec<(UsageProvider, PathBuf, fs::Metadata)> = Vec::new();
    collect_jsonl_recursive(
        UsageProvider::Claude,
        &sources.claude_roots,
        CLAUDE_MAX_DEPTH,
        &mut discovered,
    );
    collect_jsonl_recursive(
        UsageProvider::Codex,
        &sources.codex_roots,
        CODEX_MAX_DEPTH,
        &mut discovered,
    );
    collect_antigravity_transcripts(&sources.antigravity_roots, &mut discovered);

    for (provider, path, sym_meta) in discovered {
        let dev = sym_meta.dev();
        let ino = sym_meta.ino();
        let key = format!("{dev}:{ino}");
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        let size = sym_meta.len();
        let mtime_secs = sym_meta.mtime();

        if let Some(existing) = cache.files.get(&key) {
            if existing.provider == provider
                && existing.size == size
                && existing.mtime_secs == mtime_secs
                && existing.offset == size
            {
                continue;
            }
        }

        let Some((mut file, meta)) = open_regular_no_symlink(&path) else {
            seen_keys.remove(&key);
            continue;
        };
        let actual_size = meta.len();
        let actual_mtime = meta.mtime();

        let entry = cache
            .files
            .entry(key)
            .or_insert_with(|| CachedFile::new(dev, ino, provider));

        if entry.provider != provider
            || actual_size < entry.offset
            || (actual_size == entry.offset && entry.mtime_secs != actual_mtime)
        {
            entry.reset(provider);
            dirty = true;
        } else if entry.offset == actual_size && entry.mtime_secs == actual_mtime {
            continue;
        }

        let old_offset = entry.offset;
        if actual_size > entry.offset {
            if file.seek(SeekFrom::Start(entry.offset)).is_err() {
                continue;
            }
            let scan_stats = scan_file_append(&mut file, entry, actual_size);
            cache.stats.malformed_lines = cache
                .stats
                .malformed_lines
                .saturating_add(scan_stats.malformed_lines);
            cache.stats.oversized_lines = cache
                .stats
                .oversized_lines
                .saturating_add(scan_stats.oversized_lines);
            if entry.offset != old_offset
                || scan_stats.malformed_lines > 0
                || scan_stats.oversized_lines > 0
            {
                dirty = true;
            }
        }
        if entry.size != actual_size || entry.mtime_secs != actual_mtime {
            entry.size = actual_size;
            entry.mtime_secs = actual_mtime;
            dirty = true;
        }
    }

    let before_prune = cache.files.len();
    cache.files.retain(|k, _| seen_keys.contains(k));
    if cache.files.len() != before_prune {
        dirty = true;
    }

    if dirty {
        cache.updated_at = now;
        let data =
            serde_json::to_vec(&cache).map_err(|e| format!("serializing usage cache: {e}"))?;
        if data.len() as u64 <= MAX_CACHE_BYTES {
            util::write_private(cache_path, &data)
                .map_err(|e| format!("saving usage cache: {e}"))?;
        }
    }

    Ok(cache)
}

fn collect_jsonl_recursive(
    provider: UsageProvider,
    roots: &[PathBuf],
    max_depth: usize,
    out: &mut Vec<(UsageProvider, PathBuf, fs::Metadata)>,
) {
    let mut count = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = Vec::new();
    for root in roots {
        let Ok(meta) = fs::symlink_metadata(root) else {
            continue;
        };
        if meta.file_type().is_dir() {
            stack.push((root.clone(), 0));
        }
    }
    while let Some((dir, depth)) = stack.pop() {
        if count >= MAX_FILES_PER_PROVIDER {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for path in children {
            if count >= MAX_FILES_PER_PROVIDER {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < max_depth {
                    stack.push((path, depth + 1));
                }
            } else if ft.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e == "jsonl")
            {
                out.push((provider, path, meta));
                count += 1;
            }
        }
    }
}

fn collect_antigravity_transcripts(
    roots: &[PathBuf],
    out: &mut Vec<(UsageProvider, PathBuf, fs::Metadata)>,
) {
    let mut count = 0usize;
    for root in roots {
        let Ok(root_meta) = fs::symlink_metadata(root) else {
            continue;
        };
        if !root_meta.file_type().is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if count >= MAX_FILES_PER_PROVIDER {
                break;
            }
            let Ok(cm) = fs::symlink_metadata(&child) else {
                continue;
            };
            if !cm.file_type().is_dir() {
                continue;
            }
            // Check intermediate dirs are not symlinks either.
            let sys_dir = child.join(".system_generated");
            let logs_dir = sys_dir.join("logs");
            let Ok(sm) = fs::symlink_metadata(&sys_dir) else {
                continue;
            };
            if !sm.file_type().is_dir() {
                continue;
            }
            let Ok(lm) = fs::symlink_metadata(&logs_dir) else {
                continue;
            };
            if !lm.file_type().is_dir() {
                continue;
            }
            let transcript = logs_dir.join("transcript.jsonl");
            let Ok(tm) = fs::symlink_metadata(&transcript) else {
                continue;
            };
            if tm.file_type().is_file() {
                out.push((UsageProvider::Antigravity, transcript, tm));
                count += 1;
            }
        }
    }
}

enum LineOutcome {
    Eof,
    Line {
        bytes: Vec<u8>,
        raw_len: u64,
        terminated: bool,
    },
    Oversized {
        raw_len: u64,
        terminated: bool,
    },
    IoErr,
}

fn read_bounded_jsonl_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> LineOutcome {
    let mut buf = Vec::new();
    let mut raw_len: u64 = 0;
    let mut too_long = false;
    loop {
        let avail = match reader.fill_buf() {
            Ok(a) => a,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return LineOutcome::IoErr,
        };
        if avail.is_empty() {
            if raw_len == 0 {
                return LineOutcome::Eof;
            }
            if too_long {
                return LineOutcome::Oversized {
                    raw_len,
                    terminated: false,
                };
            }
            return LineOutcome::Line {
                bytes: buf,
                raw_len,
                terminated: false,
            };
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let chunk = pos + 1;
            raw_len = raw_len.saturating_add(chunk as u64);
            if !too_long {
                if buf.len() + pos > max_bytes {
                    too_long = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                }
            }
            reader.consume(chunk);
            return if too_long {
                LineOutcome::Oversized {
                    raw_len,
                    terminated: true,
                }
            } else {
                LineOutcome::Line {
                    bytes: buf,
                    raw_len,
                    terminated: true,
                }
            };
        }
        let n = avail.len();
        raw_len = raw_len.saturating_add(n as u64);
        if !too_long {
            if buf.len() + n > max_bytes {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(avail);
            }
        }
        reader.consume(n);
    }
}

fn scan_file_append(file: &mut File, entry: &mut CachedFile, file_size: u64) -> CacheStats {
    let mut stats = CacheStats::default();
    let remaining_budget = file_size
        .saturating_sub(entry.offset)
        .min(MAX_BYTES_PER_FILE_SCAN);
    let mut reader = BufReader::with_capacity(64 * 1024, file.take(remaining_budget));
    let mut consumed: u64 = 0;

    loop {
        match read_bounded_jsonl_line(&mut reader, MAX_LINE_BYTES) {
            LineOutcome::Eof | LineOutcome::IoErr => break,
            LineOutcome::Oversized {
                raw_len,
                terminated,
            } => {
                stats.oversized_lines = stats.oversized_lines.saturating_add(1);
                if terminated {
                    consumed = consumed.saturating_add(raw_len);
                } else {
                    // Unterminated oversized line at EOF: stop without advancing past it.
                    break;
                }
            }
            LineOutcome::Line {
                bytes,
                raw_len,
                terminated,
            } => {
                let line = match std::str::from_utf8(&bytes) {
                    Ok(s) => s.trim_end_matches('\r'),
                    Err(_) => {
                        if terminated {
                            stats.malformed_lines = stats.malformed_lines.saturating_add(1);
                            consumed = consumed.saturating_add(raw_len);
                            continue;
                        }
                        break;
                    }
                };
                if line.trim().is_empty() {
                    if terminated {
                        consumed = consumed.saturating_add(raw_len);
                        continue;
                    }
                    break;
                }
                let ok = match entry.provider {
                    UsageProvider::Claude => parse_claude_line(line, entry),
                    UsageProvider::Codex => parse_codex_line(line, entry),
                    UsageProvider::Antigravity => parse_antigravity_line(line, entry),
                };
                if ok {
                    consumed = consumed.saturating_add(raw_len);
                } else if terminated {
                    stats.malformed_lines = stats.malformed_lines.saturating_add(1);
                    consumed = consumed.saturating_add(raw_len);
                } else {
                    // Mid-write trailing line without newline: retry next scan.
                    break;
                }
            }
        }
    }

    entry.offset = entry.offset.saturating_add(consumed);
    stats
}

// ---------------------------------------------------------------- Claude Code parser

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "isApiErrorMessage", default)]
    is_api_error: bool,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
}

/// Returns `false` only if the line should be treated as malformed (or incomplete EOF line).
fn parse_claude_line(line: &str, entry: &mut CachedFile) -> bool {
    if !(line.contains("\"assistant\"") && line.contains("\"usage\"")) {
        // Only reject as malformed if it doesn't even start like a JSON object when unterminated.
        return line.trim_start().starts_with('{') && line.trim_end().ends_with('}');
    }
    let Ok(rec) = serde_json::from_str::<ClaudeLine>(line) else {
        return false;
    };
    if rec.kind.as_deref() != Some("assistant") || rec.is_api_error {
        return true;
    }
    let Some(msg) = rec.message else {
        return true;
    };
    let Some(usage) = msg.usage else {
        return true;
    };
    let Some(model) = msg.model.as_deref().and_then(sanitize_model_name) else {
        return true;
    };
    let Some(ts) = rec.timestamp.as_deref().and_then(util::parse_iso8601) else {
        return true;
    };
    let date = util::utc_date_from_ts(ts);
    let incoming = TokenCounts {
        input: usage.input_tokens,
        output: usage.output_tokens,
        cache_read: usage.cache_read_input_tokens,
        cache_write: usage.cache_creation_input_tokens,
        requests: 1,
    };
    if incoming.total() == 0 {
        return true;
    }

    if let Some(msg_id) = msg.id.as_deref().filter(|s| !s.is_empty()) {
        let id_hash = fnv1a64(msg_id);
        let dedup = entry
            .claude_dedup
            .get_or_insert_with(ClaudeDedupState::default);
        if let Some(prev) = dedup.recent.iter_mut().find(|x| x.id_hash == id_hash) {
            let merged = prev.counts.max_tokens(incoming);
            let delta = merged.token_delta_from(prev.counts);
            prev.counts = merged;
            let prev_date = prev.date.clone();
            let prev_model = prev.model.clone();
            if delta.total() > 0 {
                entry.add_to_bucket(&prev_date, &prev_model, delta);
            }
            return true;
        }
        if dedup.recent.len() >= MAX_CLAUDE_DEDUP_ENTRIES {
            dedup.recent.remove(0);
        }
        dedup.recent.push(ClaudeSeenMsg {
            id_hash,
            date: date.clone(),
            model: model.clone(),
            counts: incoming,
        });
    }

    entry.add_to_bucket(&date, &model, incoming);
    true
}

// ---------------------------------------------------------------- Codex CLI parser
// Implemented from upstream `openai/codex` rollout schema (`event_msg`/`token_count`
// using `total_token_usage` deltas / `last_token_usage` dedup + `turn_context` model).
// Not verified against live Codex files on this machine.

#[derive(Deserialize)]
struct CodexLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    model: Option<String>,
    info: Option<CodexTokenInfo>,
}

#[derive(Deserialize)]
struct CodexTokenInfo {
    total_token_usage: Option<CodexTotal>,
    last_token_usage: Option<CodexTotal>,
}

fn parse_codex_line(line: &str, entry: &mut CachedFile) -> bool {
    if !(line.contains("\"turn_context\"")
        || line.contains("\"session_meta\"")
        || line.contains("\"token_count\""))
    {
        return line.trim_start().starts_with('{') && line.trim_end().ends_with('}');
    }
    let Ok(rec) = serde_json::from_str::<CodexLine>(line) else {
        return false;
    };
    let Some(payload) = rec.payload else {
        return true;
    };
    match rec.kind.as_deref() {
        Some("turn_context" | "session_meta") => {
            if let Some(m) = payload.model.as_deref().and_then(sanitize_model_name) {
                let state = entry
                    .codex_state
                    .get_or_insert_with(CodexFileState::default);
                state.current_model = Some(m);
            }
            true
        }
        Some("event_msg") if payload.kind.as_deref() == Some("token_count") => {
            let Some(info) = payload.info else {
                return true;
            };
            let Some(ts) = rec.timestamp.as_deref().and_then(util::parse_iso8601) else {
                return true;
            };
            let date = util::utc_date_from_ts(ts);
            let state = entry
                .codex_state
                .get_or_insert_with(CodexFileState::default);

            let delta: Option<(u64, u64, u64)> =
                match (info.total_token_usage, info.last_token_usage) {
                    (Some(tot), last_opt) => {
                        if state.last_total.as_ref() == Some(&tot) {
                            // Rate-limit-only rebroadcast: no new tokens consumed.
                            return true;
                        }
                        let d = match &state.last_total {
                            Some(prev)
                                if tot.input_tokens >= prev.input_tokens
                                    && tot.cached_input_tokens >= prev.cached_input_tokens
                                    && tot.output_tokens >= prev.output_tokens =>
                            {
                                Some((
                                    tot.input_tokens - prev.input_tokens,
                                    tot.cached_input_tokens - prev.cached_input_tokens,
                                    tot.output_tokens - prev.output_tokens,
                                ))
                            }
                            Some(_) => last_opt.as_ref().and_then(|lt| {
                                if state.last_turn.as_ref() == Some(lt) || lt.is_zero() {
                                    None
                                } else {
                                    Some((
                                        lt.input_tokens,
                                        lt.cached_input_tokens,
                                        lt.output_tokens,
                                    ))
                                }
                            }),
                            None => {
                                if tot.is_zero() {
                                    None
                                } else {
                                    Some((
                                        tot.input_tokens,
                                        tot.cached_input_tokens,
                                        tot.output_tokens,
                                    ))
                                }
                            }
                        };
                        state.last_total = Some(tot);
                        state.last_turn = last_opt;
                        d
                    }
                    (None, Some(lt)) => {
                        if state.last_turn.as_ref() == Some(&lt) || lt.is_zero() {
                            return true;
                        }
                        let d = (lt.input_tokens, lt.cached_input_tokens, lt.output_tokens);
                        state.last_turn = Some(lt);
                        Some(d)
                    }
                    (None, None) => None,
                };

            let Some((d_in_total, d_cached, d_out)) = delta else {
                return true;
            };
            // In OpenAI/Codex accounting, `cached_input_tokens` is a subset of `input_tokens`,
            // and `reasoning_output_tokens` is a subset of `output_tokens`.
            let cache_read = d_cached.min(d_in_total);
            let input = d_in_total.saturating_sub(cache_read);
            let counts = TokenCounts {
                input,
                output: d_out,
                cache_read,
                cache_write: 0,
                requests: 1,
            };
            if counts.total() == 0 {
                return true;
            }
            let model = state
                .current_model
                .clone()
                .unwrap_or_else(|| "codex-unknown".to_string());
            entry.add_to_bucket(&date, &model, counts);
            true
        }
        _ => true,
    }
}

// ---------------------------------------------------------------- Antigravity parser

#[derive(Deserialize)]
struct AntigravityLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    created_at: Option<String>,
    model: Option<String>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
}

fn parse_antigravity_line(line: &str, entry: &mut CachedFile) -> bool {
    if !(line.contains("\"PLANNER_RESPONSE\"") || line.contains("\"CHECKPOINT\"")) {
        return line.trim_start().starts_with('{') && line.trim_end().ends_with('}');
    }
    let Ok(rec) = serde_json::from_str::<AntigravityLine>(line) else {
        return false;
    };
    let is_checkpoint = match rec.kind.as_deref() {
        Some("PLANNER_RESPONSE") => false,
        Some("CHECKPOINT") => true,
        _ => return true,
    };
    let Some(ts) = rec.created_at.as_deref().and_then(util::parse_iso8601) else {
        return true;
    };
    let counts = TokenCounts {
        input: rec.input_tokens,
        output: rec.output_tokens,
        cache_read: rec.cache_read_tokens,
        cache_write: rec.cache_write_tokens,
        requests: 1,
    };
    if counts.total() == 0 {
        return true;
    }
    let model = rec
        .model
        .as_deref()
        .and_then(sanitize_model_name)
        .unwrap_or_else(|| {
            if is_checkpoint {
                "antigravity-checkpoint".to_string()
            } else {
                "unknown".to_string()
            }
        });
    let date = util::utc_date_from_ts(ts);
    entry.add_to_bucket(&date, &model, counts);
    true
}

// ---------------------------------------------------------------- Reporting & aggregation

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportPeriod {
    Today,
    Week,
    Month,
    Since(i64),
}

impl ReportPeriod {
    pub fn resolve(self, now: i64) -> (&'static str, String, String) {
        let until = util::utc_date_from_ts(now);
        match self {
            ReportPeriod::Today => ("today", until.clone(), until),
            ReportPeriod::Week => (
                "week",
                util::utc_date_from_ts(util::utc_days_ago(now, 6)),
                until,
            ),
            ReportPeriod::Month => (
                "month",
                util::utc_date_from_ts(util::utc_days_ago(now, 29)),
                until,
            ),
            ReportPeriod::Since(ts) => ("since", util::utc_date_from_ts(ts), until),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupBy {
    Day,
    Model,
    Provider,
}

impl GroupBy {
    pub const fn name(self) -> &'static str {
        match self {
            GroupBy::Day => "day",
            GroupBy::Model => "model",
            GroupBy::Provider => "provider",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "day" | "date" => Some(GroupBy::Day),
            "model" => Some(GroupBy::Model),
            "provider" => Some(GroupBy::Provider),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct RowAccum {
    counts: TokenCounts,
    priced_cost_usd: f64,
    has_priced: bool,
    unpriced_tokens: u64,
}

impl RowAccum {
    fn add(&mut self, counts: TokenCounts, est_cost: Option<f64>) {
        self.counts.add_assign(counts);
        match est_cost {
            Some(c) if c.is_finite() => {
                self.priced_cost_usd += c;
                self.has_priced = true;
            }
            _ => {
                self.unpriced_tokens = self.unpriced_tokens.saturating_add(counts.total());
            }
        }
    }

    fn into_row(self, key: String) -> ReportRow {
        let est = self
            .has_priced
            .then_some((self.priced_cost_usd * 10_000.0).round() / 10_000.0);
        ReportRow {
            key,
            counts: self.counts,
            estimated_cost_usd: est,
            unpriced_tokens: self.unpriced_tokens,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReportRow {
    pub key: String,
    pub counts: TokenCounts,
    pub estimated_cost_usd: Option<f64>,
    pub unpriced_tokens: u64,
}

#[derive(Clone, Debug)]
pub struct UsageReport {
    pub generated_at: i64,
    pub cache_present: bool,
    pub cache_updated_at: Option<i64>,
    pub period_kind: &'static str,
    pub since: String,
    pub until: String,
    pub group_by: GroupBy,
    pub provider_filter: Option<UsageProvider>,
    pub files_by_provider: BTreeMap<UsageProvider, usize>,
    pub totals: ReportRow,
    pub rows: Vec<ReportRow>,
}

pub fn build_report(
    cache: Option<&UsageCache>,
    pricing: &PricingTable,
    period: ReportPeriod,
    group_by: GroupBy,
    provider_filter: Option<UsageProvider>,
    now: i64,
) -> UsageReport {
    let (period_kind, since, until) = period.resolve(now);
    let mut files_by_provider: BTreeMap<UsageProvider, usize> = BTreeMap::new();
    let mut grouped: BTreeMap<String, RowAccum> = BTreeMap::new();
    let mut total_acc = RowAccum::default();

    if let Some(cache) = cache {
        for f in cache.files.values() {
            if provider_filter.is_some_and(|p| f.provider != p) {
                continue;
            }
            *files_by_provider.entry(f.provider).or_insert(0) += 1;
            for b in &f.buckets {
                if b.date < since || b.date > until {
                    continue;
                }
                let est = pricing.estimate_cost(&b.model, &b.counts);
                let key = match group_by {
                    GroupBy::Day => b.date.clone(),
                    GroupBy::Model => b.model.clone(),
                    GroupBy::Provider => f.provider.name().to_string(),
                };
                grouped.entry(key).or_default().add(b.counts, est);
                total_acc.add(b.counts, est);
            }
        }
    }

    let mut rows: Vec<ReportRow> = grouped
        .into_iter()
        .map(|(k, acc)| acc.into_row(k))
        .collect();
    match group_by {
        GroupBy::Day => rows.sort_by(|a, b| a.key.cmp(&b.key)),
        GroupBy::Model | GroupBy::Provider => rows.sort_by(|a, b| {
            b.counts
                .total()
                .cmp(&a.counts.total())
                .then_with(|| a.key.cmp(&b.key))
        }),
    }

    UsageReport {
        generated_at: now,
        cache_present: cache.is_some(),
        cache_updated_at: cache.map(|c| c.updated_at),
        period_kind,
        since,
        until,
        group_by,
        provider_filter,
        files_by_provider,
        totals: total_acc.into_row("total".to_string()),
        rows,
    }
}

pub fn round_pct_1(ratio: Option<f64>) -> Option<f64> {
    ratio.map(|r| (r * 1000.0).round() / 10.0)
}

fn round_usd_4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn share_pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        ((part as f64 / whole as f64) * 1000.0).round() / 10.0
    }
}

#[derive(Clone, Debug, Default)]
struct OverviewAccum {
    counts: TokenCounts,
    priced_cost_usd: f64,
    has_priced: bool,
    cache_savings_usd: f64,
    has_savings: bool,
    priced_cache_read_tokens: u64,
    priced_tokens: u64,
    unpriced_tokens: u64,
    providers: BTreeSet<UsageProvider>,
}

impl OverviewAccum {
    fn add(
        &mut self,
        provider: UsageProvider,
        counts: TokenCounts,
        est_cost: Option<f64>,
        cache_savings: Option<f64>,
    ) {
        self.counts.add_assign(counts);
        self.providers.insert(provider);
        let tok = counts.total();
        match est_cost {
            Some(c) if c.is_finite() => {
                self.priced_cost_usd += c;
                self.has_priced = true;
                self.priced_tokens = self.priced_tokens.saturating_add(tok);
                self.priced_cache_read_tokens = self
                    .priced_cache_read_tokens
                    .saturating_add(counts.cache_read);
            }
            _ => {
                self.unpriced_tokens = self.unpriced_tokens.saturating_add(tok);
            }
        }
        if let Some(s) = cache_savings.filter(|v| v.is_finite()) {
            self.cache_savings_usd += s;
            self.has_savings = true;
        }
    }

    fn into_row(self, key: String, period_total: u64) -> OverviewRow {
        let total = self.counts.total();
        OverviewRow {
            key,
            counts: self.counts,
            estimated_cost_usd: self.has_priced.then(|| round_usd_4(self.priced_cost_usd)),
            cache_savings_usd: self
                .has_savings
                .then(|| round_usd_4(self.cache_savings_usd.max(0.0))),
            unpriced_tokens: self.unpriced_tokens,
            share_pct: share_pct(total, period_total),
            providers: self.providers.into_iter().collect(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OverviewRow {
    pub key: String,
    pub counts: TokenCounts,
    pub estimated_cost_usd: Option<f64>,
    pub cache_savings_usd: Option<f64>,
    pub unpriced_tokens: u64,
    pub share_pct: f64,
    pub providers: Vec<UsageProvider>,
}

#[derive(Clone, Debug)]
pub struct ComparisonSummary {
    pub kind: &'static str,
    pub label: String,
    pub baseline_tokens: u64,
    pub baseline_cost_usd: Option<f64>,
    pub delta_tokens: i64,
    pub delta_pct: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct CacheSavingsSummary {
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_hit_pct: Option<f64>,
    pub estimated_saved_usd: Option<f64>,
    pub priced_cache_read_tokens: u64,
}

#[derive(Clone, Debug)]
pub struct PeakDay {
    pub date: String,
    pub total_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct OverviewStats {
    pub period_days: usize,
    pub active_days: usize,
    pub avg_tokens_per_active_day: u64,
    pub avg_tokens_per_request: u64,
    pub peak_day: Option<PeakDay>,
}

#[derive(Clone, Debug)]
pub struct UsageOverview {
    pub generated_at: i64,
    pub cache_present: bool,
    pub cache_updated_at: Option<i64>,
    pub period_kind: &'static str,
    pub since: String,
    pub until: String,
    pub provider_filter: Option<UsageProvider>,
    pub available_providers: Vec<UsageProvider>,
    pub files_by_provider: BTreeMap<UsageProvider, usize>,
    pub totals: OverviewRow,
    pub comparison: ComparisonSummary,
    pub cache_savings: CacheSavingsSummary,
    pub stats: OverviewStats,
    pub daily: Vec<OverviewRow>,
    pub recent_7d: Vec<OverviewRow>,
    pub providers: Vec<OverviewRow>,
    pub models: Vec<OverviewRow>,
    pub unpriced_models: Vec<String>,
}

fn calendar_dates_between(start_ts: i64, end_ts: i64, max_days: usize) -> Vec<String> {
    let start_day = util::start_of_utc_day(start_ts);
    let end_day = util::start_of_utc_day(end_ts);
    if end_day < start_day {
        return Vec::new();
    }
    let span = ((end_day - start_day) / 86_400) as usize + 1;
    let first = if span > max_days {
        end_day - ((max_days - 1) as i64) * 86_400
    } else {
        start_day
    };
    let mut out = Vec::with_capacity(span.min(max_days));
    let mut cur = first;
    while cur <= end_day {
        out.push(util::utc_date_from_ts(cur));
        cur = cur.saturating_add(86_400);
    }
    out
}

pub fn build_overview(
    cache: Option<&UsageCache>,
    pricing: &PricingTable,
    period: ReportPeriod,
    provider_filter: Option<UsageProvider>,
    now: i64,
) -> UsageOverview {
    let (period_kind, since, until) = period.resolve(now);
    let today_start = util::start_of_utc_day(now);
    let (since_ts, baseline_start_ts, baseline_end_ts, comp_kind, comp_label, comp_divisor) =
        match period {
            ReportPeriod::Today => (
                today_start,
                util::utc_days_ago(now, 7),
                util::utc_days_ago(now, 1),
                "vs_7d_daily_avg",
                "vs 7d daily avg".to_string(),
                7.0_f64,
            ),
            ReportPeriod::Week => (
                util::utc_days_ago(now, 6),
                util::utc_days_ago(now, 13),
                util::utc_days_ago(now, 7),
                "vs_prior_7d",
                "vs prior 7d".to_string(),
                1.0_f64,
            ),
            ReportPeriod::Month => (
                util::utc_days_ago(now, 29),
                util::utc_days_ago(now, 59),
                util::utc_days_ago(now, 30),
                "vs_prior_30d",
                "vs prior 30d".to_string(),
                1.0_f64,
            ),
            ReportPeriod::Since(ts) => {
                let s = util::start_of_utc_day(ts);
                let span_days = ((today_start - s) / 86_400 + 1).max(1);
                (
                    s,
                    s.saturating_sub(span_days.saturating_mul(86_400)),
                    s.saturating_sub(86_400),
                    "vs_prior_period",
                    format!("vs prior {span_days}d"),
                    1.0_f64,
                )
            }
        };
    let baseline_since = util::utc_date_from_ts(baseline_start_ts);
    let baseline_until = util::utc_date_from_ts(baseline_end_ts);
    let recent_7d_since = util::utc_date_from_ts(util::utc_days_ago(now, 6));

    let mut available_set: BTreeSet<UsageProvider> = BTreeSet::new();
    let mut files_by_provider: BTreeMap<UsageProvider, usize> = BTreeMap::new();
    let mut total_acc = OverviewAccum::default();
    let mut baseline_acc = OverviewAccum::default();
    let mut daily_map: BTreeMap<String, OverviewAccum> = BTreeMap::new();
    let mut recent_7d_map: BTreeMap<String, OverviewAccum> = BTreeMap::new();
    let mut provider_map: BTreeMap<UsageProvider, OverviewAccum> = BTreeMap::new();
    let mut model_map: BTreeMap<String, OverviewAccum> = BTreeMap::new();

    if let Some(cache) = cache {
        for f in cache.files.values() {
            let matches_filter = provider_filter.is_none_or(|p| f.provider == p);
            if matches_filter {
                *files_by_provider.entry(f.provider).or_insert(0) += 1;
            }
            for b in &f.buckets {
                if util::parse_date_ymd(&b.date).is_none() {
                    continue;
                }
                let in_period = b.date >= since && b.date <= until;
                if in_period && b.counts.total() > 0 {
                    available_set.insert(f.provider);
                }
                if !matches_filter {
                    continue;
                }
                let in_baseline = b.date >= baseline_since && b.date <= baseline_until;
                let in_recent_7d = b.date >= recent_7d_since && b.date <= until;
                if !in_period && !in_baseline && !in_recent_7d {
                    continue;
                }
                let est = pricing.estimate_cost(&b.model, &b.counts);
                let sav = pricing.estimate_cache_savings_signed(&b.model, &b.counts);
                if in_period {
                    total_acc.add(f.provider, b.counts, est, sav);
                    daily_map
                        .entry(b.date.clone())
                        .or_default()
                        .add(f.provider, b.counts, est, sav);
                    provider_map
                        .entry(f.provider)
                        .or_default()
                        .add(f.provider, b.counts, est, sav);
                    model_map
                        .entry(b.model.clone())
                        .or_default()
                        .add(f.provider, b.counts, est, sav);
                }
                if in_baseline {
                    baseline_acc.add(f.provider, b.counts, est, sav);
                }
                if in_recent_7d {
                    recent_7d_map
                        .entry(b.date.clone())
                        .or_default()
                        .add(f.provider, b.counts, est, sav);
                }
            }
        }
    }

    if let Some(p) = provider_filter {
        if available_set.is_empty() && cache.is_some() {
            available_set.insert(p);
        }
    }
    let available_providers: Vec<UsageProvider> = available_set.into_iter().collect();

    let period_total = total_acc.counts.total();
    let cache_savings = CacheSavingsSummary {
        cache_read_tokens: total_acc.counts.cache_read,
        cache_write_tokens: total_acc.counts.cache_write,
        cache_hit_pct: round_pct_1(total_acc.counts.cache_hit_ratio()),
        estimated_saved_usd: total_acc
            .has_savings
            .then(|| round_usd_4(total_acc.cache_savings_usd.max(0.0))),
        priced_cache_read_tokens: total_acc.priced_cache_read_tokens,
    };
    let totals = total_acc.into_row("total".to_string(), period_total);

    let comparison = if since_ts > today_start {
        ComparisonSummary {
            kind: "no_baseline",
            label: "future window".into(),
            baseline_tokens: 0,
            baseline_cost_usd: None,
            delta_tokens: 0,
            delta_pct: None,
        }
    } else {
        let baseline_tokens = (baseline_acc.counts.total() as f64 / comp_divisor).round() as u64;
        let baseline_cost_usd = baseline_acc
            .has_priced
            .then(|| round_usd_4(baseline_acc.priced_cost_usd / comp_divisor));
        let delta_tokens = (totals.counts.total() as i128 - baseline_tokens as i128)
            .clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        let delta_pct = (baseline_tokens > 0).then(|| {
            (((totals.counts.total() as f64 - baseline_tokens as f64) / baseline_tokens as f64)
                * 1000.0)
                .round()
                / 10.0
        });
        ComparisonSummary {
            kind: comp_kind,
            label: comp_label,
            baseline_tokens,
            baseline_cost_usd,
            delta_tokens,
            delta_pct,
        }
    };

    // Build daily rows ascending, filling zero-activity calendar days (capped at 90 for `Since`).
    let mut daily_dates = calendar_dates_between(since_ts, today_start, 90);
    for d in daily_map.keys() {
        if !daily_dates.contains(d) {
            daily_dates.push(d.clone());
        }
    }
    daily_dates.sort();
    let daily: Vec<OverviewRow> = daily_dates
        .into_iter()
        .map(|d| {
            daily_map
                .remove(&d)
                .unwrap_or_default()
                .into_row(d, period_total)
        })
        .collect();

    // Build recent_7d ascending (always 7 calendar days ending today).
    let recent_7d_dates = calendar_dates_between(util::utc_days_ago(now, 6), today_start, 7);
    let recent_7d_total: u64 = recent_7d_map
        .values()
        .map(|a| a.counts.total())
        .fold(0u64, u64::saturating_add);
    let recent_7d: Vec<OverviewRow> = recent_7d_dates
        .into_iter()
        .map(|d| {
            recent_7d_map
                .remove(&d)
                .unwrap_or_default()
                .into_row(d, recent_7d_total)
        })
        .collect();

    let period_days = ((today_start - since_ts) / 86_400 + 1).max(1) as usize;
    let active_days = daily.iter().filter(|r| r.counts.total() > 0).count();
    let avg_tokens_per_active_day = period_total.checked_div(active_days as u64).unwrap_or(0);
    let avg_tokens_per_request = period_total
        .checked_div(totals.counts.requests)
        .unwrap_or(0);
    let peak_day = daily
        .iter()
        .filter(|r| r.counts.total() > 0)
        .max_by(|a, b| {
            a.counts
                .total()
                .cmp(&b.counts.total())
                .then_with(|| a.key.cmp(&b.key))
        })
        .map(|r| PeakDay {
            date: r.key.clone(),
            total_tokens: r.counts.total(),
            estimated_cost_usd: r.estimated_cost_usd,
        });
    let stats = OverviewStats {
        period_days,
        active_days,
        avg_tokens_per_active_day,
        avg_tokens_per_request,
        peak_day,
    };

    let mut providers: Vec<OverviewRow> = provider_map
        .into_iter()
        .map(|(p, acc)| acc.into_row(p.name().to_string(), period_total))
        .collect();
    providers.sort_by(|a, b| {
        b.counts
            .total()
            .cmp(&a.counts.total())
            .then_with(|| a.key.cmp(&b.key))
    });

    let mut models: Vec<OverviewRow> = model_map
        .into_iter()
        .map(|(m, acc)| acc.into_row(m, period_total))
        .collect();
    models.sort_by(|a, b| {
        b.counts
            .total()
            .cmp(&a.counts.total())
            .then_with(|| a.key.cmp(&b.key))
    });

    let mut unpriced_pairs: Vec<(&str, u64)> = models
        .iter()
        .filter(|m| m.unpriced_tokens > 0)
        .map(|m| (m.key.as_str(), m.unpriced_tokens))
        .collect();
    unpriced_pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let unpriced_models: Vec<String> = unpriced_pairs
        .into_iter()
        .map(|(k, _)| k.to_string())
        .collect();

    UsageOverview {
        generated_at: now,
        cache_present: cache.is_some(),
        cache_updated_at: cache.map(|c| c.updated_at),
        period_kind,
        since,
        until,
        provider_filter,
        available_providers,
        files_by_provider,
        totals,
        comparison,
        cache_savings,
        stats,
        daily,
        recent_7d,
        providers,
        models,
        unpriced_models,
    }
}

fn overview_row_to_json(r: &OverviewRow, sanitize_key: fn(&str) -> String) -> Value {
    let provs: Vec<&str> = r.providers.iter().map(|p| p.name()).collect();
    json!({
        "key": sanitize_key(&r.key),
        "input_tokens": r.counts.input,
        "output_tokens": r.counts.output,
        "cache_read_tokens": r.counts.cache_read,
        "cache_write_tokens": r.counts.cache_write,
        "total_tokens": r.counts.total(),
        "requests": r.counts.requests,
        "cache_hit_pct": round_pct_1(r.counts.cache_hit_ratio()),
        "estimated_cost_usd": r.estimated_cost_usd,
        "cache_savings_usd": r.cache_savings_usd,
        "unpriced_tokens": r.unpriced_tokens,
        "share_pct": r.share_pct,
        "providers": provs,
    })
}

pub fn overview_to_json(
    overview: &UsageOverview,
    row_limit: Option<usize>,
    sanitize_key: fn(&str) -> String,
) -> Value {
    let daily_slice = match row_limit {
        Some(lim) => &overview.daily[overview.daily.len().saturating_sub(lim)..],
        None => &overview.daily[..],
    };
    let providers_slice = match row_limit {
        Some(lim) => &overview.providers[..overview.providers.len().min(lim)],
        None => &overview.providers[..],
    };
    let models_slice = match row_limit {
        Some(lim) => &overview.models[..overview.models.len().min(lim)],
        None => &overview.models[..],
    };
    let daily_json: Vec<Value> = daily_slice
        .iter()
        .map(|r| overview_row_to_json(r, sanitize_key))
        .collect();
    let recent_7d_json: Vec<Value> = overview
        .recent_7d
        .iter()
        .map(|r| overview_row_to_json(r, sanitize_key))
        .collect();
    let providers_json: Vec<Value> = providers_slice
        .iter()
        .map(|r| overview_row_to_json(r, sanitize_key))
        .collect();
    let models_json: Vec<Value> = models_slice
        .iter()
        .map(|r| overview_row_to_json(r, sanitize_key))
        .collect();
    let unpriced_json: Vec<String> = match row_limit {
        Some(lim) => overview
            .unpriced_models
            .iter()
            .take(lim)
            .map(|m| sanitize_key(m))
            .collect(),
        None => overview
            .unpriced_models
            .iter()
            .map(|m| sanitize_key(m))
            .collect(),
    };
    let available: Vec<&str> = overview
        .available_providers
        .iter()
        .map(|p| p.name())
        .collect();
    let files_map: BTreeMap<&str, usize> = overview
        .files_by_provider
        .iter()
        .map(|(p, n)| (p.name(), *n))
        .collect();
    let peak_json = overview.stats.peak_day.as_ref().map(|pk| {
        json!({
            "date": sanitize_key(&pk.date),
            "total_tokens": pk.total_tokens,
            "estimated_cost_usd": pk.estimated_cost_usd,
        })
    });
    json!({
        "generated_at": overview.generated_at,
        "cache_present": overview.cache_present,
        "cache_updated_at": overview.cache_updated_at,
        "period": overview.period_kind,
        "since": overview.since,
        "until": overview.until,
        "provider_filter": overview.provider_filter.map(UsageProvider::name),
        "available_providers": available,
        "cost_basis": pricing::COST_BASIS,
        "cost_disclaimer": pricing::COST_DISCLAIMER,
        "files_by_provider": files_map,
        "totals": overview_row_to_json(&overview.totals, sanitize_key),
        "comparison": {
            "kind": overview.comparison.kind,
            "label": overview.comparison.label,
            "baseline_tokens": overview.comparison.baseline_tokens,
            "baseline_cost_usd": overview.comparison.baseline_cost_usd,
            "delta_tokens": overview.comparison.delta_tokens,
            "delta_pct": overview.comparison.delta_pct,
        },
        "cache_savings": {
            "cache_read_tokens": overview.cache_savings.cache_read_tokens,
            "cache_write_tokens": overview.cache_savings.cache_write_tokens,
            "cache_hit_pct": overview.cache_savings.cache_hit_pct,
            "estimated_saved_usd": overview.cache_savings.estimated_saved_usd,
            "priced_cache_read_tokens": overview.cache_savings.priced_cache_read_tokens,
        },
        "stats": {
            "period_days": overview.stats.period_days,
            "active_days": overview.stats.active_days,
            "avg_tokens_per_active_day": overview.stats.avg_tokens_per_active_day,
            "avg_tokens_per_request": overview.stats.avg_tokens_per_request,
            "peak_day": peak_json,
        },
        "daily": daily_json,
        "recent_7d": recent_7d_json,
        "providers": providers_json,
        "models": models_json,
        "unpriced_models": unpriced_json,
    })
}

pub fn report_to_json(
    report: &UsageReport,
    row_limit: Option<usize>,
    sanitize_key: fn(&str) -> String,
) -> Value {
    let total_rows = report.rows.len();
    let truncated = row_limit.is_some_and(|lim| total_rows > lim);
    let shown_rows = match row_limit {
        Some(lim) => &report.rows[..total_rows.min(lim)],
        None => &report.rows[..],
    };
    let rows_json: Vec<Value> = shown_rows
        .iter()
        .map(|r| {
            json!({
                "key": sanitize_key(&r.key),
                "input_tokens": r.counts.input,
                "output_tokens": r.counts.output,
                "cache_read_tokens": r.counts.cache_read,
                "cache_write_tokens": r.counts.cache_write,
                "total_tokens": r.counts.total(),
                "requests": r.counts.requests,
                "cache_hit_pct": round_pct_1(r.counts.cache_hit_ratio()),
                "estimated_cost_usd": r.estimated_cost_usd,
                "unpriced_tokens": r.unpriced_tokens,
            })
        })
        .collect();
    let files_map: BTreeMap<&str, usize> = report
        .files_by_provider
        .iter()
        .map(|(p, n)| (p.name(), *n))
        .collect();
    let mut obj = json!({
        "generated_at": report.generated_at,
        "cache_present": report.cache_present,
        "cache_updated_at": report.cache_updated_at,
        "period": report.period_kind,
        "since": report.since,
        "until": report.until,
        "group_by": report.group_by.name(),
        "provider_filter": report.provider_filter.map(UsageProvider::name),
        "cost_basis": pricing::COST_BASIS,
        "cost_disclaimer": pricing::COST_DISCLAIMER,
        "files_by_provider": files_map,
        "truncated": truncated,
        "total_rows": total_rows,
        "totals": {
            "input_tokens": report.totals.counts.input,
            "output_tokens": report.totals.counts.output,
            "cache_read_tokens": report.totals.counts.cache_read,
            "cache_write_tokens": report.totals.counts.cache_write,
            "total_tokens": report.totals.counts.total(),
            "requests": report.totals.counts.requests,
            "cache_hit_pct": round_pct_1(report.totals.counts.cache_hit_ratio()),
            "estimated_cost_usd": report.totals.estimated_cost_usd,
            "unpriced_tokens": report.totals.unpriced_tokens,
        },
        "rows": rows_json,
    });
    if row_limit.is_none() {
        if let Some(m) = obj.as_object_mut() {
            m.remove("truncated");
        }
    }
    obj
}

pub fn today_summary_from_cache(
    cache: &UsageCache,
    pricing: &PricingTable,
    now: i64,
) -> Option<Value> {
    let report = build_report(
        Some(cache),
        pricing,
        ReportPeriod::Today,
        GroupBy::Day,
        None,
        now,
    );
    let week_report = build_report(
        Some(cache),
        pricing,
        ReportPeriod::Week,
        GroupBy::Day,
        None,
        now,
    );
    let total = report.totals.counts.total();
    let week_total = week_report.totals.counts.total();
    if total == 0 && week_total == 0 {
        return None;
    }
    Some(json!({
        "date": report.since,
        "total_tokens": total,
        "week_total_tokens": week_total,
        "input_tokens": report.totals.counts.input,
        "output_tokens": report.totals.counts.output,
        "cache_read_tokens": report.totals.counts.cache_read,
        "cache_write_tokens": report.totals.counts.cache_write,
        "requests": report.totals.counts.requests,
        "cache_hit_pct": round_pct_1(report.totals.counts.cache_hit_ratio()),
        "estimated_cost_usd": report.totals.estimated_cost_usd,
        "unpriced_tokens": report.totals.unpriced_tokens,
        "cost_basis": pricing::COST_BASIS,
        "updated_at": report.cache_updated_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "espial-usage-{name}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn total_for(cache: &UsageCache, provider: UsageProvider, model: Option<&str>) -> TokenCounts {
        let mut acc = TokenCounts::default();
        for f in cache.files.values().filter(|f| f.provider == provider) {
            for b in &f.buckets {
                if model.is_none_or(|m| b.model == m) {
                    acc.add_assign(b.counts);
                }
            }
        }
        acc
    }

    #[test]
    fn sanitize_model_name_rejects_paths_and_synthetic() {
        assert_eq!(
            sanitize_model_name("claude-sonnet-5-6").as_deref(),
            Some("claude-sonnet-5-6")
        );
        assert_eq!(
            sanitize_model_name("openai/gpt-5-codex").as_deref(),
            Some("openai/gpt-5-codex")
        );
        assert_eq!(
            sanitize_model_name("gemini-4-neon-xhigh").as_deref(),
            Some("gemini-4-neon-xhigh")
        );
        assert_eq!(sanitize_model_name("<synthetic>"), None);
        assert_eq!(sanitize_model_name(""), None);
        assert_eq!(sanitize_model_name("../etc/passwd"), None);
        assert_eq!(sanitize_model_name("a/b/c"), None);
        assert_eq!(sanitize_model_name("/leading"), None);
        assert_eq!(sanitize_model_name("trailing/"), None);
        assert_eq!(sanitize_model_name("user@example.com"), None);
        assert_eq!(sanitize_model_name(&"a".repeat(81)), None);
    }

    #[test]
    fn claude_dedups_blocks_skips_errors_and_reads_subagents() {
        let tmp = TempDir::new("claude");
        let proj = tmp.root.join(".claude/projects/proj-a");
        let sub = proj.join("sess-1/subagents");
        fs::create_dir_all(&sub).unwrap();

        let main_file = proj.join("sess-1.jsonl");
        let main_content = concat!(
            r#"{"type":"user","timestamp":"2026-12-27T10:00:00Z","message":{"role":"user","content":"secret prompt"}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-27T10:00:01Z","isApiErrorMessage":true,"message":{"id":"msg_err","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-27T10:00:02Z","message":{"id":"msg_1","model":"claude-sonnet-5-6","usage":{"input_tokens":10,"output_tokens":100,"cache_read_input_tokens":500,"cache_creation_input_tokens":200}}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-27T10:00:03Z","message":{"id":"msg_1","model":"claude-sonnet-5-6","usage":{"input_tokens":10,"output_tokens":100,"cache_read_input_tokens":500,"cache_creation_input_tokens":200}}}"#,
            "\n"
        );
        fs::write(&main_file, main_content).unwrap();

        let sub_file = sub.join("agent-1.jsonl");
        fs::write(
            &sub_file,
            concat!(
                r#"{"type":"assistant","timestamp":"2026-12-27T10:05:00Z","message":{"id":"msg_sub","model":"claude-haiku-5-5","usage":{"input_tokens":5,"output_tokens":20,"cache_read_input_tokens":50,"cache_creation_input_tokens":0}}}"#,
                "\n"
            ),
        )
        .unwrap();

        let cp = tmp.root.join("data/usage-cache.json");
        let lp = tmp.root.join("data/usage.lock");
        let sources = UsageSources::default_for_home(&tmp.root);
        let cache = refresh_cache_at(&cp, &lp, &sources, 1000, false).unwrap();

        let s = total_for(&cache, UsageProvider::Claude, Some("claude-sonnet-5-6"));
        assert_eq!(s.input, 10);
        assert_eq!(s.output, 100);
        assert_eq!(s.cache_read, 500);
        assert_eq!(s.cache_write, 200);
        assert_eq!(s.requests, 1);

        let h = total_for(&cache, UsageProvider::Claude, Some("claude-haiku-5-5"));
        assert_eq!(h.total(), 75);
        assert_eq!(h.requests, 1);

        // Append a later block for msg_1 with higher final output_tokens: only the delta is added.
        let mut f = OpenOptions::new().append(true).open(&main_file).unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","timestamp":"2026-12-27T10:00:05Z","message":{{"id":"msg_1","model":"claude-sonnet-5-6","usage":{{"input_tokens":10,"output_tokens":250,"cache_read_input_tokens":500,"cache_creation_input_tokens":200}}}}}}"#
        )
        .unwrap();
        drop(f);

        let cache2 = refresh_cache_at(&cp, &lp, &sources, 1001, false).unwrap();
        let s2 = total_for(&cache2, UsageProvider::Claude, Some("claude-sonnet-5-6"));
        assert_eq!(s2.input, 10);
        assert_eq!(s2.output, 250);
        assert_eq!(s2.cache_read, 500);
        assert_eq!(s2.cache_write, 200);
        assert_eq!(s2.requests, 1);
    }

    #[test]
    fn codex_rollout_deltas_rebroadcast_and_drop_fallback() {
        let tmp = TempDir::new("codex");
        let sess_dir = tmp.root.join(".codex/sessions/2026/12/27");
        fs::create_dir_all(&sess_dir).unwrap();
        let file = sess_dir.join("rollout-1.jsonl");
        let content = concat!(
            r#"{"type":"session_meta","timestamp":"2026-12-27T09:00:00Z","payload":{"model":"gpt-5-codex"}}"#,
            "\n",
            r#"{"type":"turn_context","timestamp":"2026-12-27T09:00:01Z","payload":{"model":"gpt-5-codex"}}"#,
            "\n",
            // Turn 1: input_tokens=1000 includes cached=400 -> non-cached=600, cached=400, output=150 (reasoning=50 is subset).
            r#"{"type":"event_msg","timestamp":"2026-12-27T09:00:05Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":150,"reasoning_output_tokens":50,"total_tokens":1150},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":150,"reasoning_output_tokens":50,"total_tokens":1150}}}}"#,
            "\n",
            // Rate-limit-only rebroadcast: identical total_token_usage -> must be ignored.
            r#"{"type":"event_msg","timestamp":"2026-12-27T09:00:06Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":150,"reasoning_output_tokens":50,"total_tokens":1150},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":150,"reasoning_output_tokens":50,"total_tokens":1150}}}}"#,
            "\n",
            // Model switch + Turn 2: delta input=500 (cached=200 -> non-cached=300), output=100.
            r#"{"type":"turn_context","timestamp":"2026-12-27T09:01:00Z","payload":{"model":"gpt-5-mini"}}"#,
            "\n",
            r#"{"type":"event_msg","timestamp":"2026-12-27T09:01:10Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1500,"cached_input_tokens":600,"output_tokens":250,"reasoning_output_tokens":70,"total_tokens":1750},"last_token_usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":100,"reasoning_output_tokens":20,"total_tokens":600}}}}"#,
            "\n",
            // Cumulative counter drop (e.g. compaction/fork): falls back to last_token_usage.
            r#"{"type":"event_msg","timestamp":"2026-12-27T09:02:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":300,"cached_input_tokens":100,"output_tokens":40,"reasoning_output_tokens":0,"total_tokens":340},"last_token_usage":{"input_tokens":300,"cached_input_tokens":100,"output_tokens":40,"reasoning_output_tokens":0,"total_tokens":340}}}}"#,
            "\n"
        );
        fs::write(&file, content).unwrap();

        let cp = tmp.root.join("data/usage-cache.json");
        let lp = tmp.root.join("data/usage.lock");
        let sources = UsageSources::default_for_home(&tmp.root);
        let cache = refresh_cache_at(&cp, &lp, &sources, 1000, false).unwrap();

        let codex = total_for(&cache, UsageProvider::Codex, Some("gpt-5-codex"));
        assert_eq!(codex.input, 600);
        assert_eq!(codex.cache_read, 400);
        assert_eq!(codex.output, 150);
        assert_eq!(codex.cache_write, 0);
        assert_eq!(codex.requests, 1);

        let mini = total_for(&cache, UsageProvider::Codex, Some("gpt-5-mini"));
        assert_eq!(mini.input, 500);
        assert_eq!(mini.cache_read, 300);
        assert_eq!(mini.output, 140);
        assert_eq!(mini.requests, 2);
    }

    #[test]
    fn antigravity_counts_planner_and_checkpoint_and_ignores_full_and_chunks() {
        let tmp = TempDir::new("ag");
        let logs = tmp
            .root
            .join(".gemini/antigravity/brain/conv-1/.system_generated/logs");
        let chunks = logs.join("chunks/transcript");
        fs::create_dir_all(&chunks).unwrap();

        fs::write(
            logs.join("transcript.jsonl"),
            concat!(
                r#"{"type":"PLANNER_RESPONSE","step_index":1,"created_at":"2026-12-27T12:00:00Z","model":"gemini-4-neon-xhigh","input_tokens":1000,"output_tokens":200,"cache_read_tokens":0,"status":"CANCELED"}"#,
                "\n",
                // Same step_index retried: real separate API call, both counted.
                r#"{"type":"PLANNER_RESPONSE","step_index":1,"created_at":"2026-12-27T12:00:10Z","model":"gemini-4-neon-xhigh","input_tokens":100,"output_tokens":300,"cache_read_tokens":900,"status":"DONE"}"#,
                "\n",
                // CHECKPOINT compaction call with null model: counted additively.
                r#"{"type":"CHECKPOINT","step_index":2,"created_at":"2026-12-27T12:01:00Z","model":null,"input_tokens":500,"output_tokens":400,"cache_read_tokens":1000,"status":"DONE"}"#,
                "\n"
            ),
        )
        .unwrap();
        // Duplicates in transcript_full.jsonl and chunks/ must be ignored.
        fs::write(
            logs.join("transcript_full.jsonl"),
            r#"{"type":"PLANNER_RESPONSE","step_index":9,"created_at":"2026-12-27T12:02:00Z","model":"gemini-4-neon-xhigh","input_tokens":99999,"output_tokens":99999,"cache_read_tokens":0}"#,
        )
        .unwrap();
        fs::write(
            chunks.join("00000000.jsonl"),
            r#"{"type":"PLANNER_RESPONSE","step_index":9,"created_at":"2026-12-27T12:02:00Z","model":"gemini-4-neon-xhigh","input_tokens":88888,"output_tokens":88888,"cache_read_tokens":0}"#,
        )
        .unwrap();

        let cp = tmp.root.join("data/usage-cache.json");
        let lp = tmp.root.join("data/usage.lock");
        let sources = UsageSources::default_for_home(&tmp.root);
        let cache = refresh_cache_at(&cp, &lp, &sources, 1000, false).unwrap();

        let neon = total_for(
            &cache,
            UsageProvider::Antigravity,
            Some("gemini-4-neon-xhigh"),
        );
        assert_eq!(neon.input, 1100);
        assert_eq!(neon.output, 500);
        assert_eq!(neon.cache_read, 900);
        assert_eq!(neon.requests, 2);

        let ckpt = total_for(
            &cache,
            UsageProvider::Antigravity,
            Some("antigravity-checkpoint"),
        );
        assert_eq!(ckpt.input, 500);
        assert_eq!(ckpt.output, 400);
        assert_eq!(ckpt.cache_read, 1000);
        assert_eq!(ckpt.requests, 1);
    }

    #[test]
    fn privacy_cache_keys_use_dev_ino_and_strip_all_content_and_paths() {
        let tmp = TempDir::new("privacy");
        let secret_dir = tmp.root.join(".claude/projects/secret-client-folder-999");
        fs::create_dir_all(&secret_dir).unwrap();
        let file = secret_dir.join("private-session-file-888.jsonl");
        fs::write(
            &file,
            concat!(
                r#"{"type":"assistant","cwd":"/home/alice/secret-client-folder-999","timestamp":"2026-12-27T10:00:00Z","message":{"id":"secret-msg-id-777","model":"claude-opus-5-6","content":[{"type":"text","text":"CONFIDENTIAL_PROMPT_TEXT_123 Bearer sk-secret-token-456 alice@corp.example"}],"usage":{"input_tokens":42,"output_tokens":7,"cache_read_input_tokens":100,"cache_creation_input_tokens":0}}}"#,
                "\n"
            ),
        )
        .unwrap();

        let cp = tmp.root.join("data/usage-cache.json");
        let lp = tmp.root.join("data/usage.lock");
        let sources = UsageSources::default_for_home(&tmp.root);
        let cache = refresh_cache_at(&cp, &lp, &sources, 1000, false).unwrap();

        let mode = fs::metadata(&cp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(cache.files.len(), 1);
        let key = cache.files.keys().next().unwrap();
        assert!(key.contains(':'));
        assert!(key.bytes().all(|b| b.is_ascii_digit() || b == b':'));

        let raw = fs::read_to_string(&cp).unwrap();
        for forbidden in [
            "secret-client-folder-999",
            "private-session-file-888",
            "secret-msg-id-777",
            "CONFIDENTIAL_PROMPT_TEXT_123",
            "sk-secret-token-456",
            "alice@corp.example",
            "/home/alice",
        ] {
            assert!(!raw.contains(forbidden), "cache leaked {forbidden}");
        }
    }

    #[test]
    fn incremental_append_truncation_rotation_malformed_and_symlink_safety() {
        let tmp = TempDir::new("incr");
        let proj = tmp.root.join(".claude/projects/p");
        fs::create_dir_all(&proj).unwrap();
        let file = proj.join("log.jsonl");
        let target_outside = tmp.root.join("outside.jsonl");
        fs::write(
            &target_outside,
            concat!(
                r#"{"type":"assistant","timestamp":"2026-12-27T10:00:00Z","message":{"id":"sym","model":"claude-sonnet-5-6","usage":{"input_tokens":77777,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#,
                "\n"
            ),
        )
        .unwrap();
        symlink(&target_outside, proj.join("evil-link.jsonl")).unwrap();

        // Start with 1 good line, 1 malformed line, and 1 incomplete trailing line (no newline).
        let line1 = r#"{"type":"assistant","timestamp":"2026-12-27T10:00:00Z","message":{"id":"m1","model":"claude-sonnet-5-6","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
        let line2_prefix = r#"{"type":"assistant","timestamp":"2026-12-27T10:00:01Z","message":{"id":"m2","model":"claude-sonnet-5-6","usage":{"input_tokens":20"#;
        fs::write(&file, format!("{line1}\n{{broken json\n{line2_prefix}")).unwrap();

        let cp = tmp.root.join("data/usage-cache.json");
        let lp = tmp.root.join("data/usage.lock");
        let sources = UsageSources::default_for_home(&tmp.root);

        let c1 = refresh_cache_at(&cp, &lp, &sources, 1000, false).unwrap();
        assert_eq!(c1.files.len(), 1); // symlink ignored
        assert_eq!(c1.stats.malformed_lines, 1);
        assert_eq!(total_for(&c1, UsageProvider::Claude, None).input, 10);

        // Complete the trailing line.
        let mut f = OpenOptions::new().append(true).open(&file).unwrap();
        f.write_all(
            br#","output_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#,
        )
        .unwrap();
        f.write_all(b"\n").unwrap();
        drop(f);
        let c2 = refresh_cache_at(&cp, &lp, &sources, 1001, false).unwrap();
        assert_eq!(total_for(&c2, UsageProvider::Claude, None).input, 30);
        assert_eq!(total_for(&c2, UsageProvider::Claude, None).requests, 2);
        assert_eq!(c2.stats.malformed_lines, 1);

        // Truncate file to a single new record -> resets offset and replaces old counts.
        fs::write(
            &file,
            format!(
                "{}\n",
                r#"{"type":"assistant","timestamp":"2026-12-27T10:01:00Z","message":{"id":"m3","model":"claude-sonnet-5-6","usage":{"input_tokens":7,"output_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#
            ),
        )
        .unwrap();
        let c3 = refresh_cache_at(&cp, &lp, &sources, 1002, false).unwrap();
        assert_eq!(total_for(&c3, UsageProvider::Claude, None).input, 7);
        assert_eq!(total_for(&c3, UsageProvider::Claude, None).requests, 1);

        // Rotate via atomic rename (new inode replaces old inode): old pruned, no double-count.
        let rotated = proj.join("log.jsonl.new");
        fs::write(
            &rotated,
            format!(
                "{}\n",
                r#"{"type":"assistant","timestamp":"2026-12-27T10:02:00Z","message":{"id":"m4","model":"claude-sonnet-5-6","usage":{"input_tokens":15,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#
            ),
        )
        .unwrap();
        fs::rename(&rotated, &file).unwrap();
        let c4 = refresh_cache_at(&cp, &lp, &sources, 1003, false).unwrap();
        assert_eq!(c4.files.len(), 1);
        assert_eq!(total_for(&c4, UsageProvider::Claude, None).input, 15);
        assert_eq!(total_for(&c4, UsageProvider::Claude, None).requests, 1);
    }

    #[test]
    fn oversized_line_is_skipped_without_failing_scan() {
        let tmp = TempDir::new("oversized");
        let proj = tmp.root.join(".claude/projects/p");
        fs::create_dir_all(&proj).unwrap();
        let file = proj.join("big.jsonl");
        let mut content = "x".repeat(MAX_LINE_BYTES + 128);
        content.push('\n');
        content.push_str(
            r#"{"type":"assistant","timestamp":"2026-12-27T10:00:00Z","message":{"id":"after","model":"claude-haiku-5-5","usage":{"input_tokens":12,"output_tokens":8,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#,
        );
        content.push('\n');
        fs::write(&file, content).unwrap();

        let cp = tmp.root.join("data/usage-cache.json");
        let lp = tmp.root.join("data/usage.lock");
        let sources = UsageSources::default_for_home(&tmp.root);
        let cache = refresh_cache_at(&cp, &lp, &sources, 1000, false).unwrap();
        assert_eq!(cache.stats.oversized_lines, 1);
        assert_eq!(total_for(&cache, UsageProvider::Claude, None).input, 12);
    }

    fn make_overview_fixture(now: i64) -> UsageCache {
        let d = |days_ago: i64| util::utc_date_from_ts(util::utc_days_ago(now, days_ago));
        let mut files = BTreeMap::new();
        files.insert(
            "1:1".to_string(),
            CachedFile {
                dev: 1,
                ino: 1,
                provider: UsageProvider::Claude,
                offset: 100,
                size: 100,
                mtime_secs: now,
                buckets: vec![
                    // Today: 1,000,000 input + 500,000 output + 2,000,000 cache_read + 500,000 cache_write = 4,000,000
                    DailyModelBucket {
                        date: d(0),
                        model: "claude-sonnet-5-6".into(),
                        counts: TokenCounts {
                            input: 1_000_000,
                            output: 500_000,
                            cache_read: 2_000_000,
                            cache_write: 500_000,
                            requests: 4,
                        },
                    },
                    // 2 days ago: 1,400,000 total (in week & 7d baseline for today)
                    DailyModelBucket {
                        date: d(2),
                        model: "claude-sonnet-5-6".into(),
                        counts: TokenCounts {
                            input: 400_000,
                            output: 200_000,
                            cache_read: 800_000,
                            cache_write: 0,
                            requests: 2,
                        },
                    },
                    // 10 days ago: 2,000,000 total (in prior 7d & month)
                    DailyModelBucket {
                        date: d(10),
                        model: "claude-opus-5-6".into(),
                        counts: TokenCounts {
                            input: 500_000,
                            output: 100_000,
                            cache_read: 1_400_000,
                            cache_write: 0,
                            requests: 2,
                        },
                    },
                ],
                claude_dedup: None,
                codex_state: None,
            },
        );
        files.insert(
            "1:2".to_string(),
            CachedFile {
                dev: 1,
                ino: 2,
                provider: UsageProvider::Antigravity,
                offset: 50,
                size: 50,
                mtime_secs: now,
                buckets: vec![DailyModelBucket {
                    date: d(0),
                    model: "gemini-4-neon-xhigh".into(),
                    counts: TokenCounts {
                        input: 1_000_000,
                        output: 200_000,
                        cache_read: 800_000,
                        cache_write: 0,
                        requests: 5,
                    },
                }],
                claude_dedup: None,
                codex_state: None,
            },
        );
        UsageCache {
            schema_version: CACHE_SCHEMA_VERSION,
            updated_at: now,
            files,
            stats: CacheStats::default(),
        }
    }

    #[test]
    fn overview_today_week_month_since_and_filter() {
        let now = util::parse_iso8601("2026-12-29T12:00:00Z").unwrap();
        let cache = make_overview_fixture(now);
        let pricing = PricingTable::default();

        // Today: Claude 4M + AG 2M = 6M. Baseline prior 7d [d-7..d-1] = 1.4M / 7 = 200K/day.
        let ov_today = build_overview(Some(&cache), &pricing, ReportPeriod::Today, None, now);
        assert!(ov_today.cache_present);
        assert_eq!(ov_today.totals.counts.total(), 6_000_000);
        assert_eq!(ov_today.daily.len(), 1);
        assert_eq!(ov_today.recent_7d.len(), 7);
        assert_eq!(ov_today.comparison.kind, "vs_7d_daily_avg");
        assert_eq!(ov_today.comparison.baseline_tokens, 200_000);
        assert_eq!(ov_today.comparison.delta_tokens, 5_800_000);
        assert_eq!(ov_today.comparison.delta_pct, Some(2900.0));
        assert_eq!(
            ov_today.available_providers,
            vec![UsageProvider::Claude, UsageProvider::Antigravity]
        );
        assert_eq!(ov_today.unpriced_models, vec!["gemini-4-neon-xhigh"]);
        assert_eq!(ov_today.totals.unpriced_tokens, 2_000_000);
        // Claude sonnet-5-6 today savings: 2M*(2.0-0.10) - 0.5M*(2.50-2.0) = 3.80 - 0.25 = 3.55
        assert!((ov_today.cache_savings.estimated_saved_usd.unwrap() - 3.55).abs() < 1e-4);
        assert_eq!(ov_today.cache_savings.priced_cache_read_tokens, 2_000_000);
        assert_eq!(ov_today.stats.peak_day.as_ref().unwrap().date, "2026-12-29");
        assert_eq!(ov_today.stats.avg_tokens_per_request, 6_000_000 / 9);

        // Week: 6M (d0) + 1.4M (d2) = 7.4M; prior 7d [d-13..d-7] = 2M (d10).
        let ov_week = build_overview(Some(&cache), &pricing, ReportPeriod::Week, None, now);
        assert_eq!(ov_week.totals.counts.total(), 7_400_000);
        assert_eq!(ov_week.daily.len(), 7);
        assert_eq!(
            ov_week.daily.iter().map(|r| r.counts.total()).sum::<u64>(),
            7_400_000
        );
        assert_eq!(ov_week.stats.active_days, 2);
        assert_eq!(ov_week.stats.avg_tokens_per_active_day, 3_700_000);
        assert_eq!(ov_week.comparison.kind, "vs_prior_7d");
        assert_eq!(ov_week.comparison.baseline_tokens, 2_000_000);
        assert_eq!(ov_week.comparison.delta_pct, Some(270.0));

        // Filtered by Claude: available_providers still lists BOTH providers!
        let ov_cl = build_overview(
            Some(&cache),
            &pricing,
            ReportPeriod::Today,
            Some(UsageProvider::Claude),
            now,
        );
        assert_eq!(ov_cl.totals.counts.total(), 4_000_000);
        assert_eq!(
            ov_cl.available_providers,
            vec![UsageProvider::Claude, UsageProvider::Antigravity]
        );
        assert!(ov_cl.unpriced_models.is_empty());

        // Month: 9.4M total, 30 daily slots, zero baseline -> delta_pct is None.
        let ov_mo = build_overview(Some(&cache), &pricing, ReportPeriod::Month, None, now);
        assert_eq!(ov_mo.totals.counts.total(), 9_400_000);
        assert_eq!(ov_mo.daily.len(), 30);
        assert_eq!(ov_mo.comparison.baseline_tokens, 0);
        assert_eq!(ov_mo.comparison.delta_pct, None);

        // Since 3 days ago: 4-day window, zero baseline.
        let ov_since = build_overview(
            Some(&cache),
            &pricing,
            ReportPeriod::Since(util::utc_days_ago(now, 3)),
            None,
            now,
        );
        assert_eq!(ov_since.stats.period_days, 4);
        assert_eq!(ov_since.daily.len(), 4);
        assert_eq!(ov_since.comparison.label, "vs prior 4d");

        // today_summary_from_cache includes week_total_tokens and survives empty today if week > 0.
        let ut = today_summary_from_cache(&cache, &pricing, now).unwrap();
        assert_eq!(ut["total_tokens"], 6_000_000);
        assert_eq!(ut["week_total_tokens"], 7_400_000);

        let tomorrow = now + 86_400;
        let ut_tomorrow = today_summary_from_cache(&cache, &pricing, tomorrow).unwrap();
        assert_eq!(ut_tomorrow["total_tokens"], 0);
        assert_eq!(ut_tomorrow["week_total_tokens"], 7_400_000);

        // Empty cache returns None from today_summary_from_cache.
        let empty = UsageCache::empty(now);
        assert!(today_summary_from_cache(&empty, &pricing, now).is_none());

        // overview_to_json sanitizes keys and honors row_limit.
        let j = overview_to_json(&ov_today, Some(1), |s| format!("clean:{s}"));
        assert_eq!(j["models"].as_array().unwrap().len(), 1);
        assert_eq!(j["models"][0]["key"], "clean:claude-sonnet-5-6");
        assert_eq!(j["unpriced_models"][0], "clean:gemini-4-neon-xhigh");
        assert_eq!(j["stats"]["peak_day"]["date"], "clean:2026-12-29");
    }

    #[test]
    fn overview_nets_cache_savings_across_days_rejects_bad_dates_and_tails_daily() {
        let now = util::parse_iso8601("2026-12-29T12:00:00Z").unwrap();
        let d = |days_ago: i64| util::utc_date_from_ts(util::utc_days_ago(now, days_ago));
        let mut files = BTreeMap::new();
        files.insert(
            "1:1".to_string(),
            CachedFile {
                dev: 1,
                ino: 1,
                provider: UsageProvider::Claude,
                offset: 100,
                size: 100,
                mtime_secs: now,
                buckets: vec![
                    // Day 1: write-only surcharge on claude-sonnet-5-6: 10M * (2.5 - 2.0) = -$5.00
                    DailyModelBucket {
                        date: d(1),
                        model: "claude-sonnet-5-6".into(),
                        counts: TokenCounts {
                            input: 0,
                            output: 0,
                            cache_read: 0,
                            cache_write: 10_000_000,
                            requests: 1,
                        },
                    },
                    // Day 0: read-only savings on claude-sonnet-5-6: 10M * (2.0 - 0.1) = +$19.00
                    DailyModelBucket {
                        date: d(0),
                        model: "claude-sonnet-5-6".into(),
                        counts: TokenCounts {
                            input: 0,
                            output: 0,
                            cache_read: 10_000_000,
                            cache_write: 0,
                            requests: 1,
                        },
                    },
                    // Crafted malformed date string that passes lexicographic bounds
                    DailyModelBucket {
                        date: "2026-12-25\x1b[31m Bearer sk-secret123456".into(),
                        model: "claude-sonnet-5-6".into(),
                        counts: TokenCounts {
                            input: 999_999_999,
                            output: 0,
                            cache_read: 0,
                            cache_write: 0,
                            requests: 1,
                        },
                    },
                ],
                claude_dedup: None,
                codex_state: None,
            },
        );
        let cache = UsageCache {
            schema_version: CACHE_SCHEMA_VERSION,
            updated_at: now,
            files,
            stats: CacheStats::default(),
        };
        let pricing = PricingTable::default();
        let ov = build_overview(Some(&cache), &pricing, ReportPeriod::Week, None, now);
        // Net savings across the two days must be $19.00 - $5.00 = $14.00, NOT $19.00.
        assert!((ov.cache_savings.estimated_saved_usd.unwrap() - 14.0).abs() < 1e-4);
        // Crafted date bucket must be ignored completely.
        assert_eq!(ov.totals.counts.total(), 20_000_000);
        // Truncating daily with row_limit=2 keeps the NEWEST 2 days (d(1) and d(0)).
        let j = overview_to_json(&ov, Some(2), |s| s.to_string());
        let dates: Vec<&str> = j["daily"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["key"].as_str().unwrap())
            .collect();
        assert_eq!(dates, vec![d(1), d(0)]);
    }
}
