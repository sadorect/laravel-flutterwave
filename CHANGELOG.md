# Changelog

## 0.1.0 (unreleased)

- Payments on Flutterwave's hosted checkout (v3 Standard): `initialize`, `verify`, `verify_by_reference` and `verify_payment`, which checks status, reference, amount and currency. The checkout link must be on Flutterwave's domains; test-mode domains are only accepted with a test key.
- Refunds, full and partial, checked against the verified payment and Flutterwave's minimums.
- Webhook route with a constant-time `verif-hash` check and replay protection, dispatching `WebhookReceived`, and `ChargeSucceeded` only after the payment is confirmed with the API.
- `Money` in subunits, converted to and from Flutterwave's main-unit amounts exactly, for NGN, GHS, KES, ZAR, USD, EUR and GBP.
- `Secret` and the `FLUTTERWAVE_*` configuration section, with startup checks that never print values.
- Runnable examples (`charge`, `refund`, `send_webhook`), a demo app and a TESTING.md guide for Flutterwave test mode. Examples refuse live keys unless `FLUTTERWAVE_ALLOW_LIVE=1`.
