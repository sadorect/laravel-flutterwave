//! Take a payment and verify it.
//!
//! ```shell
//! cargo run --example charge -- ada@example.com 2500.00
//! ```
//!
//! Open the printed checkout link and pay with a test card (5531 8866 5214 2950, CVV 564, expiry
//! 09/32, PIN 3310, OTP 12345). Flutterwave then sends you to example.com, which is expected.
//! Come back and press Enter: the example verifies the payment against the amount it asked for.

#[path = "support/mod.rs"]
mod support;

use laravel_flutterwave::{Currency, Flutterwave, InitializePayment, Money};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "charge <email> <naira, such as 2500.00>";
    let email = support::arg(1, usage);
    let amount = support::arg(2, usage);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            let flutterwave = laravel::resolve::<Flutterwave>().await?;
            let reference = format!("example-{}", laravel::str::random(16).to_lowercase());

            let started = flutterwave
                .initialize(
                    InitializePayment::new(&reference, &email, amount, "https://example.com/flutterwave-example")
                        .title("laravel-flutterwave example"),
                )
                .await?;

            println!("Reference: {}", started.reference);
            println!("Pay here:  {}", started.link);
            support::wait_for_enter("\nPress Enter after paying... ");

            match flutterwave.verify_payment(&started.reference, amount).await {
                Ok(transaction) => println!(
                    "Paid: {} (transaction id {}) by {:?} via {:?}",
                    transaction.amount, transaction.id, transaction.customer_email, transaction.payment_type
                ),
                Err(error) => println!("Not paid: {error}"),
            }

            Ok(())
        })
        .await,
    )
}
