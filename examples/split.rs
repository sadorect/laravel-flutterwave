//! Create a subaccount, then take a payment split with it.
//!
//! ```shell
//! cargo run --example split -- ada@example.com 1000.00
//! ```
//!
//! The subaccount is a test vendor settled to account `0690000034` at bank `044`, keeping 10%
//! for your platform. Flutterwave allows one subaccount per bank account, so to run it again,
//! change the account number (test accounts run from `0690000031` to `0690000040`). Pay with a
//! test card, then press Enter.

#[path = "support/mod.rs"]
mod support;

use laravel_flutterwave::{
    Commission, CreateSubaccount, Currency, Flutterwave, InitializePayment, Money, PaymentSplit, Percentage,
};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "split <email> <naira, such as 1000.00>";
    let email = support::arg(1, usage);
    let amount = support::arg(2, usage);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            let flutterwave = laravel::resolve::<Flutterwave>().await?;

            let vendor = flutterwave
                .create_subaccount(CreateSubaccount::new(
                    "Example Vendor",
                    "vendor@example.com",
                    "044",
                    "0690000034",
                    "08000000000",
                    "NG",
                    Commission::Percentage(Percentage::whole(10)?),
                ))
                .await?;
            println!(
                "Subaccount {} ({})",
                vendor.code,
                vendor.account_name.unwrap_or_default()
            );

            let reference = format!("example-split-{}", laravel::str::random(12).to_lowercase());
            let started = flutterwave
                .initialize(
                    InitializePayment::new(&reference, &email, amount, "https://example.com/flutterwave-example")
                        .split(PaymentSplit::new(&vendor.code)),
                )
                .await?;
            println!("Pay here: {}", started.link);
            support::wait_for_enter("\nPress Enter after paying... ");

            match flutterwave.verify_payment(&reference, amount).await {
                Ok(paid) => println!("Paid: {} (transaction {})", paid.amount, paid.id),
                Err(error) => println!("Not paid: {error}"),
            }
            Ok(())
        })
        .await,
    )
}
