//! Create a payment plan and subscribe to it.
//!
//! ```shell
//! cargo run --example subscription -- ada@example.com 500.00
//! ```
//!
//! Pay the first charge with a test card, then press Enter: the example verifies it and lists
//! the customer's subscriptions, then offers to cancel them.

#[path = "support/mod.rs"]
mod support;

use laravel_flutterwave::{CreatePlan, Currency, Flutterwave, InitializePayment, Interval, Money};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "subscription <email> <naira per month, such as 500.00>";
    let email = support::arg(1, usage);
    let amount = support::arg(2, usage);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            let flutterwave = laravel::resolve::<Flutterwave>().await?;

            let plan = flutterwave
                .create_plan(CreatePlan::new(
                    "laravel-flutterwave example",
                    amount,
                    Interval::Monthly,
                ))
                .await?;
            println!("Plan {}: {} {:?}", plan.id, plan.amount, plan.interval);

            let reference = format!("example-sub-{}", laravel::str::random(12).to_lowercase());
            let started = flutterwave
                .initialize(
                    InitializePayment::new(&reference, &email, amount, "https://example.com/flutterwave-example")
                        .payment_plan(plan.id),
                )
                .await?;
            println!("Pay here: {}", started.link);
            support::wait_for_enter("\nPress Enter after paying... ");

            match flutterwave.verify_payment(&reference, amount).await {
                Ok(paid) => println!("First charge paid: {} (transaction {})", paid.amount, paid.id),
                Err(error) => println!("Not paid: {error}"),
            }

            let subscriptions = flutterwave.subscriptions(&email, Some(plan.id)).await?;
            for subscription in &subscriptions {
                println!("Subscription {}: {}", subscription.id, subscription.status.as_str());
            }
            if !subscriptions.is_empty() {
                support::wait_for_enter("Press Enter to cancel them, or Ctrl-C to keep them... ");
                for subscription in subscriptions {
                    let cancelled = flutterwave.cancel_subscription(subscription.id).await?;
                    println!("Subscription {}: {}", cancelled.id, cancelled.status.as_str());
                }
            }
            Ok(())
        })
        .await,
    )
}
