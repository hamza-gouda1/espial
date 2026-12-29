// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Built-in public API list prices per 1M tokens and optional user overrides
//! (`~/.config/espial/pricing.json`). Every value produced here is strictly an
//! API-equivalent estimate, never a billed subscription cost.

use crate::usage::TokenCounts;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const COST_DISCLAIMER: &str =
    "API-equivalent estimate based on public list prices (not billed cost).";
pub const COST_BASIS: &str = "api_equivalent_estimate";
const MAX_PRICING_FILE_BYTES: u64 = 256 * 1024;
const MAX_PRICE_PER_MTOK: f64 = 10_000.0;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ModelPrice {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    #[serde(default)]
    pub cache_read_per_mtok: f64,
    #[serde(default)]
    pub cache_write_per_mtok: f64,
}

impl ModelPrice {
    pub const fn new(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Self {
        Self {
            input_per_mtok: input,
            output_per_mtok: output,
            cache_read_per_mtok: cache_read,
            cache_write_per_mtok: cache_write,
        }
    }

    pub fn is_valid(&self) -> bool {
        let ok = |v: f64| v.is_finite() && (0.0..=MAX_PRICE_PER_MTOK).contains(&v);
        ok(self.input_per_mtok)
            && ok(self.output_per_mtok)
            && ok(self.cache_read_per_mtok)
            && ok(self.cache_write_per_mtok)
    }

    pub fn estimate_usd(&self, counts: &TokenCounts) -> f64 {
        const MTOK: f64 = 1_000_000.0;
        (counts.input as f64 / MTOK) * self.input_per_mtok
            + (counts.output as f64 / MTOK) * self.output_per_mtok
            + (counts.cache_read as f64 / MTOK) * self.cache_read_per_mtok
            + (counts.cache_write as f64 / MTOK) * self.cache_write_per_mtok
    }

    /// Signed net cache savings (USD): read savings minus any cache-write surcharge.
    /// May be negative for write-only buckets so callers aggregating across days/files
    /// compute true net savings before clamping the final total to `>= 0.0`.
    pub fn estimate_cache_savings_signed_usd(&self, counts: &TokenCounts) -> f64 {
        const MTOK: f64 = 1_000_000.0;
        let read_savings = (self.input_per_mtok - self.cache_read_per_mtok).max(0.0);
        let write_surcharge = (self.cache_write_per_mtok - self.input_per_mtok).max(0.0);
        (counts.cache_read as f64 / MTOK) * read_savings
            - (counts.cache_write as f64 / MTOK) * write_surcharge
    }
}

/// Built-in public API list prices (USD per 1M tokens).
/// Antigravity internal model IDs (`gemini-4-neon-*`, `gemini-4-hydrogen-*`,
/// `gemini-helium-*`, `MODEL_PLACEHOLDER_*`, `antigravity-checkpoint`) are
/// intentionally omitted so they remain unpriced unless overridden by the user.
const BUILTIN_PRICES: &[(&str, ModelPrice)] = &[
    // Anthropic Claude 5.x
    ("claude-opus-5-6", ModelPrice::new(4.0, 20.0, 0.20, 5.0)),
    ("claude-opus-5-5", ModelPrice::new(4.0, 20.0, 0.20, 5.0)),
    ("claude-opus-5", ModelPrice::new(4.0, 20.0, 0.20, 5.0)),
    ("claude-sonnet-5-6", ModelPrice::new(2.0, 10.0, 0.10, 2.5)),
    ("claude-sonnet-5-5", ModelPrice::new(2.0, 10.0, 0.10, 2.5)),
    ("claude-sonnet-5", ModelPrice::new(2.0, 10.0, 0.10, 2.5)),
    ("claude-haiku-5-5", ModelPrice::new(0.10, 0.50, 0.01, 0.125)),
    ("claude-haiku-5", ModelPrice::new(0.10, 0.50, 0.01, 0.125)),
    ("claude-fable-5-2", ModelPrice::new(8.0, 40.0, 0.20, 10.0)),
    ("claude-fable-5", ModelPrice::new(8.0, 40.0, 0.20, 10.0)),
    // Anthropic Claude 4.x / 3.x
    ("claude-opus-4-6", ModelPrice::new(5.0, 25.0, 0.50, 6.25)),
    ("claude-opus-4-5", ModelPrice::new(5.0, 25.0, 0.50, 6.25)),
    ("claude-opus-4", ModelPrice::new(15.0, 75.0, 1.50, 18.75)),
    ("claude-sonnet-4", ModelPrice::new(3.0, 15.0, 0.30, 3.75)),
    ("claude-haiku-4-5", ModelPrice::new(1.0, 5.0, 0.10, 1.25)),
    ("claude-haiku-4", ModelPrice::new(1.0, 5.0, 0.10, 1.25)),
    ("claude-3-7-sonnet", ModelPrice::new(3.0, 15.0, 0.30, 3.75)),
    ("claude-3-5-sonnet", ModelPrice::new(3.0, 15.0, 0.30, 3.75)),
    ("claude-3-5-haiku", ModelPrice::new(0.80, 4.0, 0.08, 1.0)),
    ("claude-3-opus", ModelPrice::new(15.0, 75.0, 1.50, 18.75)),
    // OpenAI / Codex
    ("gpt-5-mini", ModelPrice::new(0.25, 2.0, 0.025, 0.0)),
    ("gpt-5-nano", ModelPrice::new(0.05, 0.40, 0.005, 0.0)),
    ("gpt-5-pro", ModelPrice::new(15.0, 120.0, 1.50, 0.0)),
    ("gpt-5-codex", ModelPrice::new(1.25, 10.0, 0.125, 0.0)),
    ("gpt-5", ModelPrice::new(1.25, 10.0, 0.125, 0.0)),
    ("codex-mini", ModelPrice::new(1.50, 6.0, 0.375, 0.0)),
    ("gpt-4.1-mini", ModelPrice::new(0.40, 1.60, 0.10, 0.0)),
    ("gpt-4.1-nano", ModelPrice::new(0.10, 0.40, 0.025, 0.0)),
    ("gpt-4.1", ModelPrice::new(2.0, 8.0, 0.50, 0.0)),
    ("gpt-4o-mini", ModelPrice::new(0.15, 0.60, 0.075, 0.0)),
    ("gpt-4o", ModelPrice::new(2.50, 10.0, 1.25, 0.0)),
    ("o4-mini", ModelPrice::new(1.10, 4.40, 0.275, 0.0)),
    ("o3-mini", ModelPrice::new(1.10, 4.40, 0.55, 0.0)),
    ("o3", ModelPrice::new(2.0, 8.0, 0.50, 0.0)),
    // Public Google Gemini API
    ("gemini-2.5-pro", ModelPrice::new(1.25, 10.0, 0.125, 0.0)),
    (
        "gemini-2.5-flash-lite",
        ModelPrice::new(0.10, 0.40, 0.01, 0.0),
    ),
    ("gemini-2.5-flash", ModelPrice::new(0.30, 2.50, 0.03, 0.0)),
];

#[derive(Deserialize)]
#[serde(untagged)]
enum PricingFile {
    Wrapped {
        models: BTreeMap<String, ModelPrice>,
    },
    Flat(BTreeMap<String, ModelPrice>),
}

#[derive(Clone, Debug, Default)]
pub struct PricingTable {
    overrides: BTreeMap<String, ModelPrice>,
}

impl PricingTable {
    pub fn path() -> PathBuf {
        util::config_dir().join("pricing.json")
    }

    pub fn load_strict() -> Result<Self, String> {
        Self::load_from(&Self::path())
    }

    pub fn load_or_default() -> Self {
        Self::load_strict().unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let sym = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("{}: {e}", util::tilde(path))),
        };
        if !sym.file_type().is_file() {
            return Err(format!("{}: must be a regular file", util::tilde(path)));
        }
        if sym.len() > MAX_PRICING_FILE_BYTES {
            return Err(format!(
                "{}: exceeds {MAX_PRICING_FILE_BYTES} byte limit",
                util::tilde(path)
            ));
        }
        let file = File::open(path).map_err(|e| format!("{}: {e}", util::tilde(path)))?;
        let meta = file
            .metadata()
            .map_err(|e| format!("{}: {e}", util::tilde(path)))?;
        if !meta.file_type().is_file() || meta.dev() != sym.dev() || meta.ino() != sym.ino() {
            return Err(format!("{}: file changed while opening", util::tilde(path)));
        }
        let mut buf = Vec::new();
        file.take(MAX_PRICING_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("{}: {e}", util::tilde(path)))?;
        if buf.len() as u64 > MAX_PRICING_FILE_BYTES {
            return Err(format!(
                "{}: exceeds {MAX_PRICING_FILE_BYTES} byte limit",
                util::tilde(path)
            ));
        }
        let parsed: PricingFile = serde_json::from_slice(&buf)
            .map_err(|e| format!("{}: invalid pricing JSON: {e}", util::tilde(path)))?;
        let raw_map = match parsed {
            PricingFile::Wrapped { models } => models,
            PricingFile::Flat(models) => models,
        };
        let mut overrides = BTreeMap::new();
        for (raw_key, price) in raw_map {
            let key = normalize_model_key(&raw_key);
            if key.is_empty() {
                return Err(format!("{}: empty model key", util::tilde(path)));
            }
            if !price.is_valid() {
                return Err(format!(
                    "{}: invalid price for '{key}' (must be finite and between 0 and {MAX_PRICE_PER_MTOK})",
                    util::tilde(path)
                ));
            }
            overrides.insert(key, price);
        }
        Ok(Self { overrides })
    }

    pub fn lookup(&self, model: &str) -> Option<ModelPrice> {
        let key = normalize_model_key(model);
        if key.is_empty() {
            return None;
        }
        if let Some(p) = self.overrides.get(&key) {
            return Some(*p);
        }
        if let Some(p) =
            longest_boundary_match(self.overrides.iter().map(|(k, v)| (k.as_str(), *v)), &key)
        {
            return Some(p);
        }
        if let Some((_, p)) = BUILTIN_PRICES.iter().find(|(k, _)| *k == key) {
            return Some(*p);
        }
        longest_boundary_match(BUILTIN_PRICES.iter().copied(), &key)
    }

    pub fn estimate_cost(&self, model: &str, counts: &TokenCounts) -> Option<f64> {
        self.lookup(model).map(|p| p.estimate_usd(counts))
    }

    pub fn estimate_cache_savings_signed(&self, model: &str, counts: &TokenCounts) -> Option<f64> {
        self.lookup(model)
            .map(|p| p.estimate_cache_savings_signed_usd(counts))
    }
}

fn normalize_model_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    for prefix in ["anthropic/", "openai/", "google/"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    lower
}

fn longest_boundary_match<'a>(
    entries: impl Iterator<Item = (&'a str, ModelPrice)>,
    key: &str,
) -> Option<ModelPrice> {
    let mut best: Option<(usize, ModelPrice)> = None;
    for (prefix, price) in entries {
        if let Some(rest) = key.strip_prefix(prefix) {
            if let Some(next) = rest.chars().next() {
                if matches!(next, '-' | '.' | '_') {
                    // Do not let base `gpt-5` swallow distinct priced tiers like `gpt-5-mini`.
                    let is_suffix_tier =
                        prefix == "gpt-5" && (rest == "-mini" || rest == "-nano" || rest == "-pro");
                    if !is_suffix_tier && best.is_none_or(|(len, _)| prefix.len() > len) {
                        best = Some((prefix.len(), price));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "espial-pricing-{name}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn exact_prefix_and_unpriced_lookups() {
        let table = PricingTable::default();
        assert_eq!(
            table.lookup("claude-sonnet-5-6"),
            Some(ModelPrice::new(2.0, 10.0, 0.10, 2.5))
        );
        assert_eq!(
            table.lookup("anthropic/claude-opus-5-5-medium"),
            Some(ModelPrice::new(4.0, 20.0, 0.20, 5.0))
        );
        assert_eq!(
            table.lookup("openai/gpt-5-2026-08-07"),
            Some(ModelPrice::new(1.25, 10.0, 0.125, 0.0))
        );
        assert_eq!(
            table.lookup("gpt-5-mini"),
            Some(ModelPrice::new(0.25, 2.0, 0.025, 0.0))
        );
        assert_eq!(
            table.lookup("google/gemini-2.5-pro"),
            Some(ModelPrice::new(1.25, 10.0, 0.125, 0.0))
        );
        // Internal Antigravity models stay unpriced unless overridden.
        for internal in [
            "gemini-4-neon-xhigh",
            "gemini-4-hydrogen-high",
            "gemini-helium-high",
            "MODEL_PLACEHOLDER_M535",
            "antigravity-checkpoint",
        ] {
            assert_eq!(
                table.lookup(internal),
                None,
                "{internal} should be unpriced"
            );
        }
    }

    #[test]
    fn estimate_usd_math() {
        let table = PricingTable::default();
        let counts = TokenCounts {
            input: 1_000_000,
            output: 500_000,
            cache_read: 2_000_000,
            cache_write: 1_000_000,
            requests: 4,
        };
        // claude-sonnet-5-6: 1*2.0 + 0.5*10.0 + 2*0.10 + 1*2.5 = 9.70
        let cost = table.estimate_cost("claude-sonnet-5-6", &counts).unwrap();
        assert!((cost - 9.70).abs() < 1e-9, "got {cost}");
        assert!(table
            .estimate_cost("gemini-4-neon-xhigh", &counts)
            .is_none());
    }

    #[test]
    fn override_formats_and_validation() {
        let p_wrap = tmp_path("wrap");
        fs::write(
            &p_wrap,
            r#"{"models":{"gemini-4-neon-xhigh":{"input_per_mtok":3.0,"output_per_mtok":15.0,"cache_read_per_mtok":0.3},"claude-sonnet-5-6":{"input_per_mtok":1.0,"output_per_mtok":5.0}}}"#,
        )
        .unwrap();
        let t = PricingTable::load_from(&p_wrap).unwrap();
        assert_eq!(
            t.lookup("gemini-4-neon-xhigh"),
            Some(ModelPrice::new(3.0, 15.0, 0.3, 0.0))
        );
        assert_eq!(
            t.lookup("claude-sonnet-5-6"),
            Some(ModelPrice::new(1.0, 5.0, 0.0, 0.0))
        );
        let _ = fs::remove_file(&p_wrap);

        let p_flat = tmp_path("flat");
        fs::write(
            &p_flat,
            r#"{"antigravity-checkpoint":{"input_per_mtok":0.5,"output_per_mtok":2.0}}"#,
        )
        .unwrap();
        let t_flat = PricingTable::load_from(&p_flat).unwrap();
        assert_eq!(
            t_flat.lookup("antigravity-checkpoint"),
            Some(ModelPrice::new(0.5, 2.0, 0.0, 0.0))
        );
        let _ = fs::remove_file(&p_flat);

        // Missing file -> default table.
        assert!(PricingTable::load_from(&tmp_path("missing")).is_ok());

        // Negative price rejected.
        let p_neg = tmp_path("neg");
        fs::write(
            &p_neg,
            r#"{"models":{"x":{"input_per_mtok":-1.0,"output_per_mtok":1.0}}}"#,
        )
        .unwrap();
        assert!(PricingTable::load_from(&p_neg).is_err());
        let _ = fs::remove_file(&p_neg);

        // Oversized file rejected.
        let p_big = tmp_path("big");
        fs::write(&p_big, "a".repeat((MAX_PRICING_FILE_BYTES + 10) as usize)).unwrap();
        assert!(PricingTable::load_from(&p_big).is_err());
        let _ = fs::remove_file(&p_big);

        // Malformed JSON rejected.
        let p_bad = tmp_path("bad");
        fs::write(&p_bad, "{not json").unwrap();
        assert!(PricingTable::load_from(&p_bad).is_err());
        let _ = fs::remove_file(&p_bad);
    }

    #[test]
    fn cache_savings_math_handles_surcharge_zero_and_overrides() {
        let table = PricingTable::default();
        // Anthropic claude-sonnet-5-6: input=2.0, cache_read=0.10, cache_write=2.50
        // read_savings = 1.90/M, write_surcharge = 0.50/M
        // 2M read * 1.90 - 1M write * 0.50 = 3.80 - 0.50 = 3.30
        let anthropic_counts = TokenCounts {
            input: 500_000,
            output: 100_000,
            cache_read: 2_000_000,
            cache_write: 1_000_000,
            requests: 2,
        };
        let s_claude = table
            .estimate_cache_savings_signed("claude-sonnet-5-6", &anthropic_counts)
            .unwrap();
        assert!((s_claude - 3.30).abs() < 1e-9, "got {s_claude}");

        // Zero cache_read with cache_write surcharge returns negative signed delta.
        let no_read = TokenCounts {
            input: 100_000,
            output: 10_000,
            cache_read: 0,
            cache_write: 500_000,
            requests: 1,
        };
        assert!(
            (table
                .estimate_cache_savings_signed("claude-sonnet-5-6", &no_read)
                .unwrap()
                + 0.25)
                .abs()
                < 1e-9
        );

        // OpenAI/Codex gpt-5-codex: input=1.25, cache_read=0.125, cache_write=0.0
        // read_savings = 1.125/M, write_surcharge = 0.0
        let codex_counts = TokenCounts {
            input: 200_000,
            output: 50_000,
            cache_read: 2_000_000,
            cache_write: 0,
            requests: 3,
        };
        let s_codex = table
            .estimate_cache_savings_signed("gpt-5-codex", &codex_counts)
            .unwrap();
        assert!((s_codex - 2.25).abs() < 1e-9, "got {s_codex}");

        // Unpriced internal Antigravity models return None.
        assert!(table
            .estimate_cache_savings_signed("gemini-4-neon-xhigh", &codex_counts)
            .is_none());

        // Custom override applies to cache savings too.
        let p_ov = tmp_path("savings-ov");
        fs::write(
            &p_ov,
            r#"{"models":{"gemini-4-neon-xhigh":{"input_per_mtok":4.0,"output_per_mtok":12.0,"cache_read_per_mtok":0.5,"cache_write_per_mtok":0.0}}}"#,
        )
        .unwrap();
        let ov = PricingTable::load_from(&p_ov).unwrap();
        let s_ov = ov
            .estimate_cache_savings_signed("gemini-4-neon-xhigh", &codex_counts)
            .unwrap();
        assert!((s_ov - 7.0).abs() < 1e-9, "got {s_ov}");
        let _ = fs::remove_file(&p_ov);

        // Heavy cache_write surcharge produces negative signed value (clamped by overview caller).
        let heavy_write = TokenCounts {
            input: 0,
            output: 0,
            cache_read: 10_000,
            cache_write: 10_000_000,
            requests: 1,
        };
        assert!(
            table
                .estimate_cache_savings_signed("claude-sonnet-5-6", &heavy_write)
                .unwrap()
                < 0.0
        );

        // Signed helper preserves write-only surcharge so multi-day aggregation nets accurately.
        let write_only = TokenCounts {
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write: 10_000_000,
            requests: 1,
        };
        let signed = table
            .estimate_cache_savings_signed("claude-sonnet-5-6", &write_only)
            .unwrap();
        assert!((signed + 5.0).abs() < 1e-9, "got {signed}");
    }
}
