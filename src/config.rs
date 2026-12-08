//! The `FLUTTERWAVE_*` configuration section.

use laravel::config::Section;
use laravel::time::ExactDuration;

use crate::Secret;

/// Settings for Flutterwave, read from `FLUTTERWAVE_*` environment variables.
///
/// | Variable | Default | Meaning |
/// | --- | --- | --- |
/// | `FLUTTERWAVE_SECRET_KEY` | required | Your `FLWSECK-…` or `FLWSECK_TEST-…` key, for API calls |
/// | `FLUTTERWAVE_PUBLIC_KEY` | none | Your `FLWPUBK-…` key, for Flutterwave's inline checkout |
/// | `FLUTTERWAVE_WEBHOOK_HASH` | none | The secret hash set in your dashboard. The webhook route is only registered when it's set |
/// | `FLUTTERWAVE_WEBHOOK_PATH` | `/flutterwave/webhook` | The webhook route, inside the `api` group |
/// | `FLUTTERWAVE_WEBHOOK_MAX_BYTES` | 262144 | The largest webhook body accepted |
/// | `FLUTTERWAVE_WEBHOOK_REPLAY_TTL` | 1440 minutes | How long processed events are remembered |
/// | `FLUTTERWAVE_WEBHOOK_ALLOWED_IPS` | none | Comma-separated source IPs to accept, if set |
/// | `FLUTTERWAVE_TIMEOUT` | 15 seconds | How long to wait for Flutterwave's API |
/// | `FLUTTERWAVE_TRANSFERS_ENABLED` | `false` | Whether this application may send transfers |
/// | `FLUTTERWAVE_TRANSFER_LIMITS` | none | Largest transfer per currency, such as `NGN 500000.00` |
// `Debug` is safe to derive: `Secret` fields print as `[redacted]`.
#[derive(Debug, Clone, Section)]
pub struct FlutterwaveConfig {
    /// The secret key used to call Flutterwave's API.
    #[env("FLUTTERWAVE_SECRET_KEY", required)]
    pub secret_key: Secret,

    /// The public key, for front-end checkout. It isn't secret.
    #[env("FLUTTERWAVE_PUBLIC_KEY")]
    pub public_key: Option<String>,

    /// The secret hash set under Settings > Webhooks in the dashboard. Flutterwave sends it, as is,
    /// in the `verif-hash` header of every webhook.
    #[env("FLUTTERWAVE_WEBHOOK_HASH")]
    pub webhook_hash: Option<Secret>,

    /// The path of the webhook route, registered in the `api` group (so `/api` is prepended).
    #[env("FLUTTERWAVE_WEBHOOK_PATH", default = "/flutterwave/webhook")]
    pub webhook_path: String,

    /// The largest webhook body accepted, in bytes.
    #[env("FLUTTERWAVE_WEBHOOK_MAX_BYTES", default = 262_144)]
    pub webhook_max_bytes: usize,

    /// How long processed webhook events are remembered, so a retried or replayed webhook isn't
    /// processed twice. Flutterwave retries 3 times, 30 minutes apart, so keep this above 2 hours.
    #[env("FLUTTERWAVE_WEBHOOK_REPLAY_TTL", minutes, default = 1_440)]
    pub webhook_replay_ttl: ExactDuration,

    /// Source IPs allowed to call the webhook. Empty accepts any source. Only set this when the
    /// application sees real client IPs (configure trusted proxies first).
    #[env("FLUTTERWAVE_WEBHOOK_ALLOWED_IPS", separator = ",")]
    pub webhook_allowed_ips: Vec<String>,

    /// How long to wait for Flutterwave's API.
    #[env("FLUTTERWAVE_TIMEOUT", seconds, default = 15)]
    pub timeout: ExactDuration,

    /// Whether this application may send money out with transfers. Off by default.
    #[env("FLUTTERWAVE_TRANSFERS_ENABLED", default = false)]
    pub transfers_enabled: bool,

    /// The largest single transfer per currency, such as `NGN 500000.00,KES 20000.00`. When set,
    /// transfers in a currency that isn't listed are refused.
    #[env("FLUTTERWAVE_TRANSFER_LIMITS", separator = ",")]
    pub transfer_limits: Vec<String>,
}

impl FlutterwaveConfig {
    /// Whether the secret key is a test-mode key.
    #[must_use]
    pub fn is_test(&self) -> bool {
        self.secret_key.expose().starts_with("FLWSECK_TEST-")
    }

    /// Parse `FLUTTERWAVE_TRANSFER_LIMITS` into amounts.
    pub fn transfer_limits(&self) -> Result<Vec<crate::Money>, crate::MoneyError> {
        self.transfer_limits.iter().map(|limit| limit.trim().parse()).collect()
    }
}
