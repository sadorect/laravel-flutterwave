//! The service provider that wires the package into an application.

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::{Flutterwave, FlutterwaveConfig, webhook};

/// Registers the Flutterwave config section, the [`Flutterwave`] client and, when
/// `FLUTTERWAVE_WEBHOOK_HASH` is set, the webhook route.
pub struct FlutterwaveServiceProvider;

impl ServiceProvider for FlutterwaveServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        #[cfg(feature = "billable")]
        app.migrations().add(crate::billable::migrations());

        app.singleton(async |app| Ok(Flutterwave::new(app.config().section::<FlutterwaveConfig>())));

        let config = app.config().section::<FlutterwaveConfig>();
        if config.webhook_hash.as_ref().is_some_and(|hash| !hash.is_empty()) {
            let path = config.webhook_path.clone();
            app.routing().api(move |route| {
                route.post(&path, webhook);
            });
        }
    }

    // The trait's `boot` is async; these checks just don't need to await anything.
    #[allow(clippy::unused_async_trait_impl)]
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<FlutterwaveConfig>();

        // Messages name the variable, never its value.
        let key = config.secret_key.expose();
        if !(key.starts_with("FLWSECK-") || key.starts_with("FLWSECK_TEST-")) {
            return Err(laravel::abort_with(
                500,
                "FLUTTERWAVE_SECRET_KEY must be a secret key starting with FLWSECK- or FLWSECK_TEST-.",
            ));
        }

        if let Some(public_key) = config.public_key.as_deref().filter(|key| !key.is_empty()) {
            let expected = if config.is_test() { "FLWPUBK_TEST-" } else { "FLWPUBK-" };
            if !public_key.starts_with(expected) {
                return Err(laravel::abort_with(
                    500,
                    "FLUTTERWAVE_PUBLIC_KEY must be a public key (FLWPUBK-…) in the same mode as FLUTTERWAVE_SECRET_KEY.",
                ));
            }
        }

        if config.transfer_limits().is_err() {
            return Err(laravel::abort_with(
                500,
                "FLUTTERWAVE_TRANSFER_LIMITS must be comma-separated amounts such as `NGN 500000.00`.",
            ));
        }

        if let Some(hash) = &config.webhook_hash
            && !hash.is_empty()
            && hash.expose().len() < 16
        {
            return Err(laravel::abort_with(
                500,
                "FLUTTERWAVE_WEBHOOK_HASH must be at least 16 characters: it's the only check on incoming webhooks.",
            ));
        }

        if !config.webhook_path.starts_with('/') {
            return Err(laravel::abort_with(
                500,
                "FLUTTERWAVE_WEBHOOK_PATH must start with `/`.",
            ));
        }

        if config.webhook_replay_ttl.as_secs() < 2 * 60 * 60 {
            return Err(laravel::abort_with(
                500,
                "FLUTTERWAVE_WEBHOOK_REPLAY_TTL must be at least 2 hours (120 minutes), because Flutterwave retries webhooks for 90 minutes.",
            ));
        }

        if config
            .webhook_allowed_ips
            .iter()
            .any(|ip| ip.trim().parse::<std::net::IpAddr>().is_err())
        {
            return Err(laravel::abort_with(
                500,
                "FLUTTERWAVE_WEBHOOK_ALLOWED_IPS must be a comma-separated list of IP addresses.",
            ));
        }

        Ok(())
    }
}
