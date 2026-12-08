# Security

## Reporting a vulnerability

Please don't open a public issue. Report it privately through GitHub's **Report a vulnerability** button on the repository's Security tab. You'll get a reply within 7 days.

## Flutterwave v3 webhooks aren't signed

Flutterwave's v3 webhooks carry the secret hash from your dashboard, unchanged, in the `verif-hash` header. There's no signature over the body, no timestamp and no event id. Anyone who learns the hash can send a webhook that passes the check, and a captured webhook can be sent again.

So this crate never treats a webhook as proof of payment. `ChargeSucceeded` is dispatched only after the transaction is fetched from Flutterwave's API, reported as `successful`, and matches the webhook's reference, amount and currency. A forged webhook can at most dispatch `WebhookReceived`, whose data is marked as unconfirmed.

## What this crate defends against

| Threat | Defence |
| --- | --- |
| Forged webhooks | The `verif-hash` header is compared in constant time with `FLUTTERWAVE_WEBHOOK_HASH`, which must be at least 16 characters. Wrong or missing hashes get `401`. Without a hash, the route isn't registered at all. |
| Forged payments in webhooks | `charge.completed` is confirmed with the verify endpoint; a webhook that disagrees with it, or names a transaction Flutterwave doesn't know, is ignored. |
| Replayed webhooks | Each event (name, transaction id and status) is recorded in the cache for 24 hours (Flutterwave retries for 90 minutes), so a captured webhook can't credit an order twice. |
| Retry storms after a failure | A failing listener, or Flutterwave being down, forgets the event and answers `500` so Flutterwave's retry is processed, instead of being lost or applied twice. |
| Spoofed "payment succeeded" redirects | `verify_payment` looks the payment up by your own reference and checks status, amount and currency against the price you pass in. The redirect's `status` and `transaction_id` are never trusted. |
| Kobo/naira and float mix-ups | Flutterwave uses main units with decimals. `Money` stores subunits with their currency, converts at the API through exact decimal text, never computes with floating point, and rejects amounts with more than two decimal places. |
| Leaked keys | `Secret` redacts `Debug`, has no `Display` or `Serialize`, and is zeroed on drop. Startup errors name the variable, never its value. The API host is fixed, so the secret key can't be sent elsewhere by configuration. |
| Injection in references | References are limited to letters, digits, `-`, `_`, `.` and `=`, and sent as an encoded query parameter. Transaction ids are numbers. |
| Oversized bodies | Bodies over 256 KB are refused before they're parsed. |
| Over-refunds | Refunds are checked against the verified payment: it must be paid, in the same currency, the refund no larger, and not below Flutterwave's minimum. |
| Redirects to look-alike sites | Checkout and card-authentication links are only returned if they're `https` pages on `flutterwave.com` or `f4b-flutterwave.com` (and, with a test key only, `dev-flutterwave.com`). |
| Unwanted payouts | Transfers are refused unless `FLUTTERWAVE_TRANSFERS_ENABLED=true`, and above the per-currency `FLUTTERWAVE_TRANSFER_LIMITS`; with limits set, other currencies are refused. Flutterwave also requires the server's IP to be whitelisted. The response must match the reference and amount sent. |
| Forged transfer and subscription webhooks | `TransferSettled` is dispatched only when the transfer fetched from the API has the final status the webhook claims; `SubscriptionChanged` only when the customer's subscriptions at Flutterwave show it. Forged ones are ignored and not remembered. |
| Card token leaks | Reusable card tokens are only returned by `saved_card`, as a `Secret`. They're never on `Transaction`, events or logs. |
| Subscriptions activated without paying | Billing activates a stored subscription only from a charge the API confirmed, with the checkout's reference and the plan's exact price, or a renewal from the same email for the plan's price. |

## What it can't do for you

- **Check your prices.** `ChargeSucceeded` proves Flutterwave took the money. Your listener must still call `transaction.ensure_paid(order.total())` with the amount from your own database.
- **Make listeners idempotent.** Replay protection stops duplicate webhooks, but a queued listener can still be retried by your queue. Make fulfilment safe to run twice.
- **Share replay state between servers** unless your default cache store is shared, such as Redis or the database.
- **Store card tokens safely.** Encrypt them at rest and charge them only for the customer they belong to.
- **Approve payouts.** Who may trigger `transfer`, and for whom, is your app's decision. Consider Flutterwave's dashboard approval for transfers as well.
- **Confirm refund webhooks.** Flutterwave's refund webhooks have no `event` field and aren't typed yet. They're dispatched as `WebhookReceived` with the whole body.
