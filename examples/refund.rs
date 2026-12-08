//! Refund a payment, in full or in part.
//!
//! ```shell
//! cargo run --example refund -- 4975363            # the whole payment
//! cargo run --example refund -- 4975363 500.00     # ₦500 of it
//! ```
//!
//! The argument is Flutterwave's transaction id, which the `charge` example prints.

#[path = "support/mod.rs"]
mod support;

use laravel_flutterwave::{CreateRefund, Currency, Flutterwave, Money};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "refund <transaction id> [naira, such as 500.00]";
    let id = support::arg(1, usage);
    let amount = std::env::args().nth(2);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let id: u64 = id.parse().map_err(|_| laravel::abort_with(422, usage))?;
            let flutterwave = laravel::resolve::<Flutterwave>().await?;

            let request = match &amount {
                Some(amount) => CreateRefund::partial(id, Money::parse_major(amount, Currency::Ngn)?),
                None => CreateRefund::full(id),
            };
            let refund = flutterwave
                .refund(request.comments("laravel-flutterwave example"))
                .await?;

            println!(
                "Refund {}: {} ({:?}, Flutterwave says {:?})",
                refund.id, refund.amount, refund.status, refund.status_detail
            );

            Ok(())
        })
        .await,
    )
}
