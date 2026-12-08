//! Fake Redis and MongoDB servers with sample data, for looking at the menu without real servers:
//! NX_DEMO_SECS=120 cargo test --bin neximus nosql::demo -- --ignored (Redis on 127.0.0.1:16379, MongoDB on
//! 127.0.0.1:37017).
use super::bson::{Bson, Doc};

#[test]
#[ignore]
fn serve_demo() {
    let secs: u64 = std::env::var("NX_DEMO_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let (_, rd) = super::redis::fake::start_at("127.0.0.1:16379", None, true);
    {
        use super::redis::fake::Val;
        let mut d = rd.lock().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let db0 = d.dbs.entry(0).or_default();
        for i in 1..=24 {
            db0.insert(format!("user:{i}").into_bytes(), (Val::Hash([("name".as_bytes().to_vec(), format!("User {i}").into_bytes()), (b"email".to_vec(), format!("user{i}@example.com").into_bytes()), (b"plan".to_vec(), if i % 3 == 0 { b"pro".to_vec() } else { b"free".to_vec() })].into_iter().collect()), -1));
        }
        for i in 1..=6 {
            db0.insert(format!("session:{i:04}").into_bytes(), (Val::Str(format!("{{\"user\":{i},\"roles\":[\"admin\",\"dev\"],\"ip\":\"10.0.0.{i}\"}}").into_bytes()), now + 3_600_000 * i as i64));
        }
        db0.insert(b"queue:mail".to_vec(), (Val::List((1..=12).map(|i| format!("mail-{i}").into_bytes()).collect()), -1));
        db0.insert(b"tags:popular".to_vec(), (Val::Set(["rust", "redis", "mongo", "linux"].iter().map(|s| s.as_bytes().to_vec()).collect()), -1));
        db0.insert(b"leaderboard".to_vec(), (Val::ZSet(vec![(b"ann".to_vec(), 120.0), (b"bob".to_vec(), 95.5), (b"cy".to_vec(), 88.0)]), -1));
        db0.insert(b"events".to_vec(), (Val::Stream((1..=5).map(|i| (format!("1700000000000-{i}"), vec![(b"type".to_vec(), b"login".to_vec()), (b"user".to_vec(), i.to_string().into_bytes())])).collect()), -1));
        db0.insert(b"config:feature-flags".to_vec(), (Val::Str(b"{\"newUi\":true,\"beta\":false}".to_vec()), -1));
        let db1 = d.dbs.entry(1).or_default();
        db1.insert(b"cache:home".to_vec(), (Val::Str(b"<html>...</html>".to_vec()), -1));
    }
    let (_, md) = super::mongo::fake::start_at("127.0.0.1:37017", None);
    {
        let mut d = md.lock().unwrap();
        let shop = d.dbs.entry("shop".into()).or_default();
        let idx = || vec![Doc::new().with("v", 2).with("key", Doc::new().with("_id", 1)).with("name", "_id_")];
        let users: Vec<Doc> = (1..=40)
            .map(|i| {
                Doc::new()
                    .with("_id", Bson::ObjectId(super::bson::oid_new()))
                    .with("name", format!("Customer {i}"))
                    .with("email", format!("c{i}@example.com"))
                    .with("age", 20 + i % 40)
                    .with("tags", vec![Bson::from("retail"), Bson::from(if i % 2 == 0 { "vip" } else { "new" })])
                    .with("address", Doc::new().with("city", if i % 3 == 0 { "Jakarta" } else { "Bandung" }).with("zip", format!("40{i:03}")))
                    .with("createdAt", Bson::DateTime(1_700_000_000_000 + i as i64 * 86_400_000))
            })
            .collect();
        let mut uidx = idx();
        uidx.push(Doc::new().with("v", 2).with("key", Doc::new().with("email", 1)).with("name", "email_1").with("unique", true));
        shop.insert("customers".into(), (users, uidx));
        let orders: Vec<Doc> = (1..=15).map(|i| Doc::new().with("_id", i).with("total", Bson::Decimal128(super::bson::decimal_parse(&format!("{}.99", i * 10)).unwrap())).with("status", if i % 4 == 0 { "shipped" } else { "open" })).collect();
        shop.insert("orders".into(), (orders, idx()));
        shop.insert("products".into(), ((1..=8).map(|i| Doc::new().with("_id", format!("sku-{i}")).with("price", 9.5 * i as f64)).collect(), idx()));
        d.dbs.entry("analytics".into()).or_default().insert("events".into(), (Vec::new(), idx()));
    }
    std::thread::sleep(std::time::Duration::from_secs(secs));
}
