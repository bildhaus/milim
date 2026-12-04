//! List prices for first-party Anthropic, OpenAI, and Gemini models.
//!
//! These providers do not say what a response cost, and their model lists
//! carry no prices, so spend limits and the cost shown for a response are
//! estimated from this table. Every figure is the provider's published
//! standard rate (no batch, priority, or regional pricing) in USD per
//! million tokens, **as of 2026-12-03**:
//!
//! - Anthropic: <https://platform.claude.com/docs/en/about-claude/pricing>
//! - OpenAI: <https://developers.openai.com/api/docs/pricing>
//! - Gemini: <https://ai.google.dev/gemini-api/docs/pricing>
//!
//! They are estimates: prices change, and an account's negotiated or tiered
//! rates are not known here. A model missing from the table has no price,
//! so a cost limit on it pauses the run rather than guess.

use milim_core::api::openai::{LongContextPricing, ModelPricing};

use crate::anthropic::{parse_claude_model, ClaudeLine};

/// A provider whose own API milim prices from this table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstParty {
    Anthropic,
    OpenAi,
    Gemini,
}

/// USD per million tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rates {
    input: f64,
    output: f64,
    /// Prompt tokens read from the cache; `None` when the provider
    /// publishes no cached rate (they cost the input price).
    cache_read: Option<f64>,
    /// Prompt tokens written to the cache; `None` when milim sees no
    /// cache-write count for the provider or writes cost the input price.
    cache_write: Option<f64>,
}

const fn rates(input: f64, output: f64, cache_read: f64) -> Rates {
    Rates {
        input,
        output,
        cache_read: Some(cache_read),
        cache_write: None,
    }
}

const fn uncached(input: f64, output: f64) -> Rates {
    Rates {
        input,
        output,
        cache_read: None,
        cache_write: None,
    }
}

/// Anthropic: input, 5-minute cache write (the TTL milim's breakpoints
/// use), cache read, output.
const fn claude(input: f64, cache_write: f64, cache_read: f64, output: f64) -> Rates {
    Rates {
        input,
        output,
        cache_read: Some(cache_read),
        cache_write: Some(cache_write),
    }
}

/// A model's rates, with the tier a request moves to when its prompt is
/// longer than the threshold.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Price {
    base: Rates,
    long_context: Option<(u32, Rates)>,
}

const fn flat(base: Rates) -> Price {
    Price {
        base,
        long_context: None,
    }
}

const fn tiered(base: Rates, threshold_tokens: u32, long: Rates) -> Price {
    Price {
        base,
        long_context: Some((threshold_tokens, long)),
    }
}

/// OpenAI prices a request above 272K input tokens at its long-context
/// rates.
const OPENAI_LONG_CONTEXT: u32 = 272_000;

/// 2027-01-01T00:00:00Z, when Gemini 3.6 Flash and 3.8 Flash leave their
/// introductory price.
const GEMINI_FLASH_PRICE_CHANGE_UNIX: u64 = 1_798_761_600;

/// The built-in list price for `model` on a first-party provider, or `None`
/// when the table has no entry for it.
pub fn first_party_pricing(provider: FirstParty, model: &str) -> Option<ModelPricing> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let price = match provider {
        FirstParty::Anthropic => claude_price(model),
        FirstParty::OpenAi => openai_price(model),
        FirstParty::Gemini => gemini_price(model, now),
    }?;
    Some(model_pricing(&price))
}

fn claude_price(model: &str) -> Option<Price> {
    use ClaudeLine::*;
    let (line, version) = parse_claude_model(model)?;
    // Exact versions only: a release this table has not seen has no price.
    let price = match (line, version?) {
        (Fable | Mythos, (5, 2)) => flat(claude(8.0, 10.0, 0.20, 40.0)),
        (Fable | Mythos, (5, 1)) => flat(claude(10.0, 12.50, 0.25, 50.0)),
        (Fable | Mythos, (5, 0)) => flat(claude(10.0, 12.50, 1.0, 50.0)),
        (Opus, (5, 5)) => flat(claude(4.0, 5.0, 0.20, 20.0)),
        (Opus, (5, 0) | (4, 8) | (4, 7) | (4, 6) | (4, 5)) => flat(claude(5.0, 6.25, 0.50, 25.0)),
        (Opus, (4, 1) | (4, 0)) => flat(claude(15.0, 18.75, 1.50, 75.0)),
        (Sonnet, (5, 5)) => flat(claude(2.0, 2.50, 0.10, 10.0)),
        (Sonnet, (5, 0)) => flat(claude(2.0, 2.50, 0.20, 10.0)),
        (Sonnet, (4, 6) | (4, 5) | (4, 0)) => flat(claude(3.0, 3.75, 0.30, 15.0)),
        // A prompt over 100,000 tokens (cache reads and writes included)
        // prices the whole request at the higher tier.
        (Haiku, (5, 5)) => tiered(
            claude(0.10, 0.125, 0.01, 0.50),
            100_000,
            claude(0.50, 0.625, 0.05, 2.50),
        ),
        (Haiku, (4, 5)) => flat(claude(1.0, 1.25, 0.10, 5.0)),
        _ => return None,
    };
    Some(price)
}

fn openai_price(model: &str) -> Option<Price> {
    let id = model.trim().to_ascii_lowercase();
    let long = |base: Rates, long: Rates| tiered(base, OPENAI_LONG_CONTEXT, long);
    let price = match strip_date_suffix(&id) {
        "gpt-6.2-astra" => long(rates(8.0, 40.0, 0.40), rates(16.0, 60.0, 0.80)),
        "gpt-6.2-sol" => long(rates(2.0, 10.0, 0.10), rates(4.0, 15.0, 0.20)),
        "gpt-6.1-sol" => long(rates(2.0, 10.0, 0.10), rates(4.0, 15.0, 0.20)),
        "gpt-6.1-terra" => long(rates(1.0, 5.0, 0.05), rates(2.0, 7.50, 0.10)),
        "gpt-6-astra" => long(rates(10.0, 50.0, 1.0), rates(20.0, 75.0, 2.0)),
        "gpt-6-sol" => long(rates(2.0, 10.0, 0.20), rates(4.0, 15.0, 0.40)),
        "gpt-6-luna" => long(rates(0.10, 0.50, 0.01), rates(0.20, 0.75, 0.02)),
        "gpt-5.6-sol" => long(rates(5.0, 30.0, 0.50), rates(10.0, 45.0, 1.0)),
        "gpt-5.6-terra" => long(rates(2.0, 12.0, 0.20), rates(4.0, 18.0, 0.40)),
        "gpt-5.6-luna" => long(rates(0.20, 1.20, 0.02), rates(0.40, 1.80, 0.04)),
        "gpt-5.5" => long(rates(5.0, 30.0, 0.50), rates(10.0, 45.0, 1.0)),
        "gpt-5.5-pro" => long(uncached(30.0, 180.0), uncached(60.0, 270.0)),
        "gpt-5.4" => long(rates(2.50, 15.0, 0.25), rates(5.0, 22.50, 0.50)),
        "gpt-5.4-pro" => long(uncached(30.0, 180.0), uncached(60.0, 270.0)),
        "gpt-5.4-mini" => flat(rates(0.75, 4.50, 0.075)),
        "gpt-5.4-nano" => flat(rates(0.20, 1.25, 0.02)),
        "gpt-5.3-codex" => flat(rates(1.75, 14.0, 0.175)),
        "gpt-5.2" => flat(rates(1.75, 14.0, 0.175)),
        "gpt-5.2-pro" => flat(uncached(21.0, 168.0)),
        "gpt-5.1" | "gpt-5" => flat(rates(1.25, 10.0, 0.125)),
        "gpt-5-mini" => flat(rates(0.25, 2.0, 0.025)),
        "gpt-5-nano" => flat(rates(0.05, 0.40, 0.005)),
        "gpt-5-pro" => flat(uncached(15.0, 120.0)),
        "gpt-4.1" => flat(rates(2.0, 8.0, 0.50)),
        "gpt-4.1-mini" => flat(rates(0.40, 1.60, 0.10)),
        "gpt-4o" => flat(rates(2.50, 10.0, 1.25)),
        "gpt-4o-mini" => flat(rates(0.15, 0.60, 0.075)),
        "o3" => flat(rates(2.0, 8.0, 0.50)),
        "o3-pro" => flat(uncached(20.0, 80.0)),
        _ => return None,
    };
    Some(price)
}

fn gemini_price(model: &str, now_unix: u64) -> Option<Price> {
    let id = model.trim().to_ascii_lowercase();
    let id = id.strip_prefix("models/").unwrap_or(&id);
    // Output rates include thinking tokens, which the adapter counts as
    // completion tokens.
    let price = match id {
        "gemini-4-carbon" | "gemini-4-argon" => flat(rates(4.0, 20.0, 0.20)),
        "gemini-4-neon" => flat(rates(3.0, 15.0, 0.15)),
        "gemini-4-hydrogen" => flat(rates(1.50, 7.50, 0.075)),
        "gemini-3.8-flash" | "gemini-3.6-flash" => {
            if now_unix < GEMINI_FLASH_PRICE_CHANGE_UNIX {
                flat(rates(0.75, 3.75, 0.075))
            } else {
                flat(rates(1.50, 7.50, 0.15))
            }
        }
        "gemini-3.5-flash-lite" => flat(rates(0.30, 2.50, 0.03)),
        "gemini-3.1-flash-lite" => flat(rates(0.25, 1.50, 0.025)),
        // Prompts over 200K tokens pay the higher tier.
        "gemini-3.1-pro-preview" | "gemini-3.1-pro-preview-customtools" => {
            tiered(rates(2.0, 12.0, 0.20), 200_000, rates(4.0, 18.0, 0.40))
        }
        "gemini-3-flash-preview" => flat(rates(0.50, 3.0, 0.05)),
        "gemini-2.5-flash-lite" => flat(rates(0.10, 0.40, 0.01)),
        _ => return None,
    };
    Some(price)
}

/// `gpt-5.4-2026-03-05` -> `gpt-5.4`: a dated snapshot costs what its alias
/// does.
fn strip_date_suffix(id: &str) -> &str {
    let Some(at) = id.len().checked_sub(11) else {
        return id;
    };
    let Some(suffix) = id.get(at..) else {
        return id;
    };
    let dated = suffix.bytes().enumerate().all(|(index, byte)| match index {
        0 | 5 | 8 => byte == b'-',
        _ => byte.is_ascii_digit(),
    });
    if dated {
        &id[..at]
    } else {
        id
    }
}

fn model_pricing(price: &Price) -> ModelPricing {
    ModelPricing {
        prompt: Some(per_token(price.base.input)),
        completion: Some(per_token(price.base.output)),
        input_cache_read: price.base.cache_read.map(per_token),
        input_cache_write: price.base.cache_write.map(per_token),
        long_context: price.long_context.map(|(threshold_tokens, long)| {
            Box::new(LongContextPricing {
                threshold_tokens,
                prompt: Some(per_token(long.input)),
                completion: Some(per_token(long.output)),
                // A tier without its own cached rate charges cached tokens
                // the tier's input price, not the base tier's cached rate.
                input_cache_read: Some(per_token(long.cache_read.unwrap_or(long.input))),
                input_cache_write: Some(per_token(long.cache_write.unwrap_or(long.input))),
            })
        }),
    }
}

/// A per-million-token price as the per-token decimal string
/// [`ModelPricing`] carries.
fn per_token(per_million: f64) -> String {
    let text = format!("{:.12}", per_million / 1_000_000.0);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use milim_core::api::openai::Usage;

    fn cost(provider: FirstParty, model: &str, usage: Usage) -> f64 {
        first_party_pricing(provider, model)
            .unwrap_or_else(|| panic!("{model} has no price"))
            .estimate_cost_usd(&usage)
            .unwrap()
    }

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "{actual} is not {expected}"
        );
    }

    #[test]
    fn prices_are_per_token_decimal_strings() {
        assert_eq!(per_token(8.0), "0.000008");
        assert_eq!(per_token(0.125), "0.000000125");
        assert_eq!(per_token(0.005), "0.000000005");
        assert_eq!(per_token(18.75), "0.00001875");
        let pricing = first_party_pricing(FirstParty::Anthropic, "claude-opus-5-5").unwrap();
        assert_eq!(pricing.prompt.as_deref(), Some("0.000004"));
        assert_eq!(pricing.completion.as_deref(), Some("0.00002"));
        assert_eq!(pricing.input_cache_read.as_deref(), Some("0.0000002"));
        assert_eq!(pricing.input_cache_write.as_deref(), Some("0.000005"));
        assert!(pricing.long_context.is_none());
    }

    #[test]
    fn claude_requests_pay_cache_write_and_read_rates() {
        // 1M uncached + 1M written + 1M read + 1M output on Sonnet 5.5.
        let usage = Usage {
            cache_read_tokens: Some(1_000_000),
            cache_write_tokens: Some(1_000_000),
            ..Usage::new(3_000_000, 1_000_000)
        };
        close(
            cost(FirstParty::Anthropic, "claude-sonnet-5-5", usage),
            2.0 + 2.50 + 0.10 + 10.0,
        );
        // Dated, dotted, and platform-prefixed ids price like the alias.
        for id in [
            "claude-sonnet-4-5-20250929",
            "claude-sonnet-4.5",
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
        ] {
            close(
                cost(FirstParty::Anthropic, id, usage),
                3.0 + 3.75 + 0.30 + 15.0,
            );
        }
        let plain = Usage::new(1_000_000, 1_000_000);
        for (model, expected) in [
            ("claude-fable-5-2", 8.0 + 40.0),
            ("claude-mythos-5-2", 8.0 + 40.0),
            ("claude-fable-5-1", 10.0 + 50.0),
            ("claude-fable-5", 10.0 + 50.0),
            ("claude-opus-5-5", 4.0 + 20.0),
            ("claude-opus-5", 5.0 + 25.0),
            ("claude-opus-4-8", 5.0 + 25.0),
            ("claude-opus-4-5-20251101", 5.0 + 25.0),
            ("claude-opus-4-1-20250805", 15.0 + 75.0),
            ("claude-sonnet-5", 2.0 + 10.0),
            ("claude-sonnet-4-6", 3.0 + 15.0),
            ("claude-haiku-4-5", 1.0 + 5.0),
        ] {
            close(cost(FirstParty::Anthropic, model, plain), expected);
        }
        // Cache reads are discounted differently per model.
        let read = Usage {
            cache_read_tokens: Some(1_000_000),
            ..Usage::new(1_000_000, 0)
        };
        close(cost(FirstParty::Anthropic, "claude-fable-5", read), 1.0);
        close(cost(FirstParty::Anthropic, "claude-fable-5-2", read), 0.20);
        close(cost(FirstParty::Anthropic, "claude-sonnet-5", read), 0.20);
    }

    #[test]
    fn haiku_5_5_prices_long_prompts_at_the_higher_tier() {
        let short = Usage::new(100_000, 10_000);
        close(
            cost(FirstParty::Anthropic, "claude-haiku-5-5", short),
            0.1 * 0.10 + 0.01 * 0.50,
        );
        // Cache reads count toward the prompt length, and are repriced too.
        let long = Usage {
            cache_read_tokens: Some(90_000),
            cache_write_tokens: Some(10_000),
            ..Usage::new(100_001, 10_000)
        };
        close(
            cost(FirstParty::Anthropic, "claude-haiku-5-5", long),
            (1.0 * 0.50 + 90_000.0 * 0.05 + 10_000.0 * 0.625 + 10_000.0 * 2.50) / 1_000_000.0,
        );
    }

    #[test]
    fn openai_models_price_cached_input_and_long_context() {
        let cached = Usage {
            cache_read_tokens: Some(500_000),
            ..Usage::new(1_000_000, 100_000)
        };
        // Past 272K input tokens the long-context rates apply.
        close(
            cost(FirstParty::OpenAi, "gpt-6.2-sol", cached),
            0.5 * 4.0 + 0.5 * 0.20 + 0.1 * 15.0,
        );
        let short = Usage {
            cache_read_tokens: Some(100_000),
            ..Usage::new(200_000, 100_000)
        };
        close(
            cost(FirstParty::OpenAi, "gpt-6.2-sol", short),
            0.1 * 2.0 + 0.1 * 0.10 + 0.1 * 10.0,
        );
        // A model without a cached rate charges cached tokens as input, in
        // either tier.
        close(
            cost(FirstParty::OpenAi, "gpt-5.5-pro", cached),
            1.0 * 60.0 + 0.1 * 270.0,
        );
        close(
            cost(FirstParty::OpenAi, "gpt-5.5-pro", short),
            0.2 * 30.0 + 0.1 * 180.0,
        );
        // Snapshots price like their alias; no long-context tier on these.
        close(
            cost(FirstParty::OpenAi, "gpt-5-mini-2025-08-07", cached),
            0.5 * 0.25 + 0.5 * 0.025 + 0.1 * 2.0,
        );
        close(
            cost(FirstParty::OpenAi, "GPT-4o-mini", Usage::new(1_000_000, 0)),
            0.15,
        );
        assert_eq!(strip_date_suffix("gpt-5.4-2026-03-05"), "gpt-5.4");
        assert_eq!(strip_date_suffix("gpt-5.4-mini"), "gpt-5.4-mini");
        assert_eq!(strip_date_suffix("o3"), "o3");
    }

    #[test]
    fn gemini_models_price_tiers_and_the_scheduled_change() {
        let usage = Usage {
            cache_read_tokens: Some(100_000),
            ..Usage::new(200_000, 50_000)
        };
        close(
            cost(FirstParty::Gemini, "gemini-3.1-pro-preview", usage),
            0.1 * 2.0 + 0.1 * 0.20 + 0.05 * 12.0,
        );
        let long = Usage {
            cache_read_tokens: Some(100_000),
            ..Usage::new(300_000, 50_000)
        };
        close(
            cost(FirstParty::Gemini, "models/gemini-3.1-pro-preview", long),
            0.2 * 4.0 + 0.1 * 0.40 + 0.05 * 18.0,
        );
        close(
            cost(
                FirstParty::Gemini,
                "gemini-4-neon",
                Usage::new(1_000_000, 1_000_000),
            ),
            3.0 + 15.0,
        );

        let before = gemini_price("gemini-3.8-flash", GEMINI_FLASH_PRICE_CHANGE_UNIX - 1).unwrap();
        let after = gemini_price("gemini-3.6-flash", GEMINI_FLASH_PRICE_CHANGE_UNIX).unwrap();
        assert_eq!(before.base, rates(0.75, 3.75, 0.075));
        assert_eq!(after.base, rates(1.50, 7.50, 0.15));
    }

    #[test]
    fn models_outside_the_table_have_no_price() {
        for (provider, model) in [
            (FirstParty::Anthropic, "claude-opus-6"),
            (FirstParty::Anthropic, "claude-sonnet-5-1"),
            (FirstParty::Anthropic, "claude-3-5-sonnet-20241022"),
            (FirstParty::Anthropic, "claude-mythos-preview"),
            (FirstParty::Anthropic, "glm-4.6"),
            (FirstParty::OpenAi, "gpt-7"),
            (FirstParty::OpenAi, "o4-mini"),
            (FirstParty::OpenAi, "claude-opus-5"),
            (FirstParty::Gemini, "gemini-2.5-pro"),
            (FirstParty::Gemini, "gemini-5-ultra"),
        ] {
            assert!(
                first_party_pricing(provider, model).is_none(),
                "{provider:?} {model}"
            );
        }
    }
}
