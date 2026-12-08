//! Print a `curl` command that sends a webhook the way Flutterwave does.
//!
//! ```shell
//! FLUTTERWAVE_WEBHOOK_HASH=... cargo run --example send_webhook -- http://localhost:8000/api/flutterwave/webhook
//! cargo run --example send_webhook -- <url> 4975363 example-abc 2500.00
//! ```
//!
//! With only a URL, the body is a harmless `transfer.completed` ping. With a transaction id,
//! reference and amount, it's a `charge.completed` webhook: the route still confirms it with
//! Flutterwave's API, so it only marks a payment paid if Flutterwave agrees.

fn main() -> std::process::ExitCode {
    let Some(url) = std::env::args().nth(1) else {
        eprintln!("Usage: send_webhook <webhook URL> [transaction id] [reference] [naira]");
        return std::process::ExitCode::from(2);
    };
    let hash = std::env::var("FLUTTERWAVE_WEBHOOK_HASH").unwrap_or_default();
    if hash.is_empty() {
        eprintln!("Set FLUTTERWAVE_WEBHOOK_HASH to the secret hash from your dashboard.");
        return std::process::ExitCode::FAILURE;
    }

    let args: Vec<String> = std::env::args().skip(2).collect();
    let body = match args.as_slice() {
        [id, reference, amount] => serde_json::json!({
            "event": "charge.completed",
            "data": {
                "id": id.parse::<u64>().unwrap_or_default(),
                "tx_ref": reference,
                "amount": amount.parse::<serde_json::Number>().ok(),
                "currency": "NGN",
                "status": "successful",
            },
        }),
        _ => serde_json::json!({
            "event": "transfer.completed",
            "data": { "id": 1, "status": "SUCCESSFUL" },
        }),
    };

    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    println!(
        "curl -i -X POST {} -H 'content-type: application/json' -H {} --data-raw {}",
        quote(&url),
        quote(&format!("verif-hash: {hash}")),
        quote(&body.to_string())
    );

    std::process::ExitCode::SUCCESS
}
