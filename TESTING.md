# Testing laravel-flutterwave end to end

This guide takes you from a fresh clone to real Flutterwave payments, refunds and webhooks in test mode. Allow about 30 minutes the first time.

There are three tools:

- **The test suite** (`cargo test`) runs everything against a faked Flutterwave. It needs no keys.
- **Examples** (`examples/`) are small command-line programs that talk to Flutterwave's real API with your test keys.
- **The demo app** (`demo/`) is a Laravel Rust app with Pay and Refund forms and the webhook route. Expose it on a public https address so Flutterwave can reach it.

> **Keys stay in your environment.** Put them in a `.env` file or export them in your shell. `.env` is ignored by git in both the crate and the demo. Never paste a key into code, an issue or a commit. If a key leaks, regenerate it in the dashboard straight away.

## 1. Before you start

You need:

- Rust 1.99 or newer: `rustup update stable`
- A Flutterwave account. Test mode works before your business is approved.
- A way to give the demo a public https address, such as a tunnel ([ngrok](https://ngrok.com), [Cloudflare Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/)) pointing at `localhost:8000`.

Run the suite once to check your toolchain:

```shell
cargo test
```

## 2. Get your test keys

In the Flutterwave dashboard, switch to **Test mode**, then:

1. **Settings > API Keys**: copy the test **secret key** (`FLWSECK_TEST-…`).
2. **Settings > Webhooks**: choose a **secret hash** of at least 16 random characters, such as the output of `openssl rand -hex 24`. You'll enter it here and in your `.env`. Also turn on **webhook retries**.

For the examples, put them in `.env` at the repository root, or export them:

```shell
export FLUTTERWAVE_SECRET_KEY=FLWSECK_TEST-...
export FLUTTERWAVE_WEBHOOK_HASH=...
```

The examples refuse to run with a live key unless you also set `FLUTTERWAVE_ALLOW_LIVE=1`.

## 3. Test cards

Use the expiry shown. Any OTP passes in test mode unless noted.

| Scenario | Card number | CVV | Expiry | PIN | OTP |
| --- | --- | --- | --- | --- | --- |
| Success with PIN (Mastercard) | `5531 8866 5214 2950` | `564` | `09/32` | `3310` | `12345` |
| Success with 3DS (Visa) | `4187 4274 1556 4246` | `828` | `09/32` | `3310` | `12345` |
| Success, no authentication (Verve) | `5061 4601 6697 6054 667` | `564` | `10/29` | | |
| Declined: do not honour | `5143 0105 2233 9965` | `276` | `08/32` | `3310` | `12345` |
| Declined: insufficient funds | `5258 5859 2266 6506` | `883` | `09/31` | `3310` | `12345` |

These come from Flutterwave's [testing guide](https://developer.flutterwave.com/docs/testing), which also lists bank transfer, USSD and mobile money test details.

## 4. Try the examples

Each example prints what it's doing. Run them from the repository root.

```shell
# Take a payment, then verify it against the amount you asked for.
# Flutterwave sends you to example.com after paying; come back and press Enter.
cargo run --example charge -- you@example.com 2500.00

# Refund the payment from the charge example, using the transaction id it printed
cargo run --example refund -- 4975363
cargo run --example refund -- 4975363 500.00

# Print a curl command that sends a webhook with your secret hash
cargo run --example send_webhook -- http://localhost:8000/api/flutterwave/webhook

# Charge the card of a paid card payment again, without checkout (the transaction id from charge).
# The bank may ask you to authenticate: the example prints the page to open.
cargo run --example saved_card -- 4975363 100.00

# Create a plan, pay its first charge, then list and cancel the subscription
cargo run --example subscription -- you@example.com 500.00

# Create a subaccount and take a payment split with it. Flutterwave allows one subaccount per
# bank account, so change the account number in examples/split.rs to run it again.
cargo run --example split -- you@example.com 1000.00

# Send ₦100 to a test bank account. Needs this machine's IP whitelisted in the dashboard.
FLUTTERWAVE_TRANSFERS_ENABLED=true cargo run --example transfer -- 044 0690000040 100.00
```

Known test-mode limits, found while testing this crate: listing subscriptions answers `400 Service error`, account lookup answers `503`, and card refunds fail with `Insufficient Wallet Balance` until your test balance is funded. The crate reports these as errors; they work in live mode.

## 5. Run the demo app

```shell
cd demo
cp .env.example .env
cargo run -- key:generate     # writes APP_KEY into .env
```

Edit `demo/.env`:

- `FLUTTERWAVE_SECRET_KEY` and `FLUTTERWAVE_WEBHOOK_HASH` from step 2.
- `DEMO_ADMIN_TOKEN`: at least 24 random characters, such as the output of `openssl rand -hex 16`. The Refund form needs it, because the page is public once it's exposed.
- `APP_URL`: the public https address that reaches the demo. Flutterwave sends customers back to it after checkout.

Create the database and start the server:

```shell
cargo run -- migrate
cargo run                      # serves http://localhost:8000
```

Before connecting Flutterwave, check the webhook route from the repository root, in another terminal:

```shell
cargo run --example send_webhook -- http://localhost:8000/api/flutterwave/webhook
```

Run the printed `curl` command. It should answer `200`, and a `transfer.completed` row appears on the demo page. Run it again: it still answers `200`, but isn't logged twice. Change one character of the hash in the command and it answers `401`.

## 6. Point Flutterwave at the demo

In the dashboard, still in **Test mode**, go to **Settings > Webhooks**:

- **URL**: `https://<your-public-address>/api/flutterwave/webhook`
- **Secret hash**: the same value as `FLUTTERWAVE_WEBHOOK_HASH`
- Turn on **retries**.

## 7. Test checklist (test mode)

Tick each one off. "Webhooks" means the demo page's table; refresh it after each step.

**Payments**

- [ ] Pay ₦100 with the PIN card. You return to the demo and see **Paid**, with a transaction id. The order shows `paid`. Webhooks show `charge.completed` and `ChargeSucceeded … (confirmed with the API)`.
- [ ] Pay with the 3DS card. Same result.
- [ ] Pay with a declined card. The callback page shows **Not paid**, and the order stays `pending`. Webhooks show the charge with status `failed`, then `ChargeFailed`, and no `ChargeSucceeded`.
- [ ] Start a payment and close the checkout tab. The order stays `pending`.
- [ ] Open `/flutterwave/callback?tx_ref=<a pending order's reference>&status=successful` yourself. It shows **Not paid**: a forged redirect can't mark an order paid.
- [ ] Pay ₦100.50. The order shows `NGN 100.50`, and the payment verifies: decimal amounts round-trip exactly.
- [ ] Set `FLUTTERWAVE_PUBLIC_KEY` and use **inline checkout**. Flutterwave's checkout opens over the page, and the callback shows **Paid**. View the page's source: it holds your `FLWPUBK_TEST-` key and never the secret key.
- [ ] Set `DEMO_SUBACCOUNT` and pay with **Split** ticked. The payment verifies, and the dashboard shows the subaccount's share.

**Subscriptions**

- [ ] Set `DEMO_PLAN_ID` and **Subscribe**. Before paying, the home page shows the subscription as `incomplete`.
- [ ] Pay. Once the charge webhook arrives, the subscription shows `active` with the transaction id.
- [ ] **Cancel subscription**. It shows `cancelled`.

**Saved cards and transfers (admin)**

- [ ] **Charge a saved card** with a paid card order's reference. The page shows the card's brand and last four digits, never the token. If the bank asks for authentication, follow the link; the new order becomes `paid` once the webhook arrives.
- [ ] Send a **transfer** with `FLUTTERWAVE_TRANSFERS_ENABLED=false`. It's refused before reaching Flutterwave.
- [ ] Set `FLUTTERWAVE_TRANSFER_LIMITS="NGN 1000.00"` and try ₦1,000.01. It's refused before reaching Flutterwave.
- [ ] With transfers on and the server's IP whitelisted, send ₦100 to bank `044`, account `0690000040`. Webhooks show `TransferSettled` with status `SUCCESSFUL`.

**Webhook security**

- [ ] In the dashboard's webhook logs, resend a `charge.completed`. It answers `200`, and no second `ChargeSucceeded` appears.
- [ ] Send a webhook with a wrong hash (the `send_webhook` command, edited). It answers `401`.
- [ ] Send a `charge.completed` for a real transaction id but a larger amount: `cargo run --example send_webhook -- <url> <transaction id> <its reference> 99999.00`. It answers `200`, but no `ChargeSucceeded` appears, and the demo's terminal says the webhook doesn't match the transaction at Flutterwave.

**Refunds**

- [ ] Refund ₦50 of a paid order. It's refused before reaching Flutterwave: below the ₦100 minimum.
- [ ] Refund more than the order's amount. It's refused before reaching Flutterwave.
- [ ] Refund a paid order in full. The page shows the refund and Flutterwave's status, such as `completed`. The refund appears in the dashboard.
- [ ] If your dashboard sends refund webhooks, a row with `(no event name)` appears: refund webhooks have no event name, and are only logged for now.

## Troubleshooting

| Symptom | Likely cause |
| --- | --- |
| The application won't start and names a `FLUTTERWAVE_` variable | The value is the wrong kind, such as a public key in `FLUTTERWAVE_SECRET_KEY`, or the webhook hash is shorter than 16 characters. The message names the variable, never the value. |
| `Flutterwave returned 401: Invalid authorization key` | The secret key is wrong, or a live key is used against test data. |
| Webhooks answer `401` | The secret hash in the dashboard and in `.env` differ. |
| Webhooks answer `404` | `FLUTTERWAVE_WEBHOOK_HASH` isn't set, so the route isn't registered. |
| Webhooks answer `403` | `FLUTTERWAVE_WEBHOOK_ALLOWED_IPS` is set but the request came from another address. |
| Customers return to `localhost` after paying | `APP_URL` still points at localhost. Set it to the public address and restart. |
| `Please enable IP Whitelisting to access this service` | Transfers need this server's IP address under **Settings > Whitelisted IP addresses** in the dashboard. |
| `Wrong token or email passed` | A saved card's token only works with the email address of the payment it came from. |
| `A subaccount with the account number and bank already exists` | Flutterwave allows one subaccount per bank account. Use the existing one (`subaccount(id)`) or another account. |
| `Flutterwave's response couldn't be read` after `initialize` | The checkout link wasn't on Flutterwave's domains (`flutterwave.com`; in test mode also `dev-flutterwave.com`). Please open an issue with the link's host (not the whole link). |
