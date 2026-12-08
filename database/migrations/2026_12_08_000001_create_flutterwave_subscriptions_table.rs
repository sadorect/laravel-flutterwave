use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("flutterwave_subscriptions", |table| {
            table.id();
            table.string("billable_type");
            table.big_integer("billable_id");
            table.string("name");
            table.big_integer("plan_id");
            table.big_integer("subscription_id").nullable().unique();
            table.string("email");
            table.string("status");
            table.big_integer("amount");
            table.string("currency");
            table.string("checkout_reference").nullable().unique();
            table.big_integer("last_transaction_id").nullable();
            table.timestamps();
            table.index(["billable_type", "billable_id", "name"]);
            table.index(["email", "plan_id"]);
        })
        .await
}
