//! Charge the card from an earlier card payment again, without checkout.
//!
//! ```shell
//! cargo run --example saved_card -- 10661991 100.00
//! ```
//!
//! The argument is the transaction id of a paid card payment, which the `charge` example prints.
//! The token is never printed.

#[path = "support/mod.rs"]
mod support;

use laravel_flutterwave::{ChargeSavedCard, Currency, Flutterwave, Money};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let usage = "saved_card <transaction id of a card payment> <naira, such as 100.00>";
    let id = support::arg(1, usage);
    let amount = support::arg(2, usage);
    let app = support::app();

    support::finish(
        app.scope(async || {
            let id: u64 = id.parse().map_err(|_| laravel::abort_with(422, usage))?;
            let amount = Money::parse_major(&amount, Currency::Ngn)?;
            let flutterwave = laravel::resolve::<Flutterwave>().await?;

            let saved = flutterwave.saved_card(id).await?;
            println!(
                "Card: {} ending {} (expires {})",
                saved.card.brand.as_deref().unwrap_or("card"),
                saved.card.last_four.as_deref().unwrap_or("????"),
                saved.card.expiry.as_deref().unwrap_or("?")
            );

            let reference = format!("example-saved-{}", laravel::str::random(12).to_lowercase());
            let charged = flutterwave
                .charge_saved_card(ChargeSavedCard::new(
                    saved.token,
                    saved.email,
                    amount,
                    &reference,
                    "https://example.com/flutterwave-example",
                ))
                .await?;
            let transaction = &charged.transaction;
            println!(
                "Charge {} ({}): {} {}",
                transaction.id, transaction.reference, transaction.amount, transaction.status
            );
            if let Some(url) = &charged.authorization_url {
                println!("The bank wants the customer to authenticate: {url}");
                support::wait_for_enter("Press Enter after authenticating... ");
            }

            match flutterwave.verify_payment(&reference, amount).await {
                Ok(paid) => println!("Verified paid: {}", paid.amount),
                Err(error) => println!("Not paid yet: {error}"),
            }
            Ok(())
        })
        .await,
    )
}
