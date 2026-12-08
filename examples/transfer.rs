//! Send money to a bank account.
//!
//! ```shell
//! FLUTTERWAVE_TRANSFERS_ENABLED=true cargo run --example transfer -- 044 0690000040 100.00
//! ```
//!
//! Flutterwave only accepts transfers from IP addresses whitelisted in the dashboard (Settings >
//! Whitelisted IP addresses). In test mode, account `0690000040` at bank `044` succeeds.

#[path = "support/mod.rs"]
mod support;

use laravel_flutterwave::{Currency, Flutterwave, InitiateTransfer, Money};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "transfer <bank code> <account number> <naira, such as 100.00>";
    let bank = support::arg(1, usage);
    let account = support::arg(2, usage);
    let amount = support::arg(3, usage);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            let flutterwave = laravel::resolve::<Flutterwave>().await?;
            // Refuse before any lookup if transfers are off or the amount is over the limit.
            flutterwave.check_transfer(amount)?;

            match flutterwave.resolve_account(&bank, &account).await {
                Ok(resolved) => println!("Account name: {}", resolved.account_name),
                Err(error) => println!("Couldn't look the account up ({error}); continuing."),
            }
            support::wait_for_enter("Press Enter to send the transfer, or Ctrl-C to stop... ");

            let reference = format!("example-payout-{}", laravel::str::random(12).to_lowercase());
            let sent = flutterwave
                .transfer(
                    InitiateTransfer::new(&bank, &account, amount, &reference).narration("laravel-flutterwave example"),
                )
                .await?;
            println!(
                "Transfer {} ({}): {} {}",
                sent.id, sent.reference, sent.amount, sent.status
            );

            support::wait_for_enter("Press Enter to check it again... ");
            let checked = flutterwave.verify_transfer(sent.id).await?;
            println!("Now: {} {}", checked.status, checked.message.unwrap_or_default());

            Ok(())
        })
        .await,
    )
}
