# Changelog

## 0.1.0 (unreleased)

- Payments on Flutterwave's hosted checkout (v3 Standard): `initialize`, `verify`, `verify_by_reference` and `verify_payment`, which checks status, reference, amount and currency. The checkout link must be on Flutterwave's domains; test-mode domains are only accepted with a test key.
- Refunds, full and partial, checked against the verified payment and Flutterwave's minimums.
- Webhook route with a constant-time `verif-hash` check and replay protection, dispatching `WebhookReceived`, and `ChargeSucceeded` only after the payment is confirmed with the API.
- `Money` in subunits, converted to and from Flutterwave's main-unit amounts exactly, for NGN, GHS, KES, ZAR, USD, EUR and GBP.
- `Secret` and the `FLUTTERWAVE_*` configuration section, with startup checks that never print values.
- Webhooks in Flutterwave's legacy format (`event.type`, such as `CARD_TRANSACTION`, without a `data` wrapper), which test-mode accounts were found to receive by default.
- A charge webhook that the API doesn't confirm isn't remembered as processed, so a forged one can't block the genuine webhook.
- API errors include the reason Flutterwave puts in `data`, such as `Insufficient Wallet Balance`. A response that can't be read is logged with its shape (field names and types, never values).
- Refunds take the transaction id from the request: the response's `tx_id` is an internal id, not the transaction id.
- Runnable examples (`charge`, `refund`, `send_webhook`), a demo app and a TESTING.md guide for Flutterwave test mode. Examples refuse live keys unless `FLUTTERWAVE_ALLOW_LIVE=1`.
