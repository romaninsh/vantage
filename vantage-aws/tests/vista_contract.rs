//! `vantage_vista::contract` over live IAM users.
//!
//! Opt-in: skipped (returns early) unless `VANTAGE_AWS_LIVE=1` is set and
//! AWS credentials are configured. Having `~/.aws/credentials` alone never
//! runs it. Read-only: the backend advertises no writes. The transactions
//! contract also runs offline and the durations one only there, against a
//! loopback endpoint.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::TimeDelta;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use vantage_aws::AwsAccount;
use vantage_aws::models::iam;
use vantage_core::{Result, error};
use vantage_dataset::prelude::ReadableValueSet;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_types::temporal::duration;
use vantage_vista::contract::{DurationFixture, Foreign, Stored, TxFixture, TxTables};
use vantage_vista::{Capability, CborValue, FilterOp, Vista, contract};

fn users_or_skip() -> Option<Vista> {
    if std::env::var("VANTAGE_AWS_LIVE").as_deref() != Ok("1") {
        eprintln!("skipping: set VANTAGE_AWS_LIVE=1 to run against real AWS");
        return None;
    }
    let Ok(aws) = AwsAccount::from_default() else {
        eprintln!("skipping: AWS credentials not configured");
        return None;
    };
    Some(
        aws.vista_factory()
            .from_table(iam::users_table(aws.clone()))
            .unwrap(),
    )
}

#[tokio::test]
async fn aws_contract_advertised() {
    let Some(users) = users_or_skip() else {
        return;
    };
    contract::check_advertised(&users).await;
}

#[tokio::test]
async fn aws_contract_clone() {
    let Some(users) = users_or_skip() else {
        return;
    };
    // Narrow to one user by name; that only drops rows when there are two.
    let names: Vec<String> = users.list_values().await.unwrap().into_keys().collect();
    if names.len() < 2 {
        eprintln!("skipping: the account needs at least two IAM users");
        return;
    }
    contract::check_clone(&users, "UserName", CborValue::Text(names[0].clone())).await;
}

/// The IAM API has no transactions, and the backend takes no writes. Both
/// tables are the users: the probe reads only the first.
struct Account(Vista);

#[async_trait]
impl TxFixture for Account {
    async fn fresh(&self) -> TxTables {
        TxTables::new(self.0.clone(), self.0.clone())
    }

    async fn fresh_pool_of_one(&self) -> TxTables {
        self.fresh().await
    }

    fn detects_deadlocks(&self) -> bool {
        false
    }

    fn supports_transactions(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn aws_transactions_hold_the_contract() {
    let Some(users) = users_or_skip() else {
        return;
    };
    contract::check_transactions(&Account(users)).await
}

const LIST_USERS: &str = r#"<?xml version="1.0"?>
<ListUsersResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/">
  <ListUsersResult>
    <Users>
      <member>
        <UserName>alice</UserName>
        <UserId>AIDAALICE</UserId>
        <Path>/</Path>
        <Arn>arn:aws:iam::123:user/alice</Arn>
        <CreateDate>2020-01-01T00:00:00Z</CreateDate>
      </member>
      <member>
        <UserName>bob</UserName>
        <UserId>AIDABOB</UserId>
        <Path>/</Path>
        <Arn>arn:aws:iam::123:user/bob</Arn>
        <CreateDate>2020-01-02T00:00:00Z</CreateDate>
      </member>
    </Users>
    <IsTruncated>false</IsTruncated>
  </ListUsersResult>
</ListUsersResponse>"#;

/// Answers one request with `reply`.
async fn answer(stream: TcpStream, reply: String) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap() == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    reader.read_exact(&mut vec![0; length]).await.unwrap();
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        reply.len()
    );
    let stream = reader.get_mut();
    stream.write_all((head + &reply).as_bytes()).await.unwrap();
}

/// Answers every request on 127.0.0.1 with what `reply` holds at the time.
async fn loopback(reply: Arc<Mutex<String>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let reply = reply.lock().unwrap().clone();
            tokio::spawn(answer(stream, reply));
        }
    });
    url
}

/// Tasks of a JSON-1.1 service that ignores the filters it is sent.
struct Durations(Arc<Mutex<String>>);

impl Durations {
    fn reply(&self, rows: &[serde_json::Value]) {
        *self.0.lock().unwrap() = json!({ "tasks": rows }).to_string();
    }
}

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        self.reply(&[]);
        let aws = AwsAccount::new("AKID", "secret", "us-east-1")
            .with_endpoint(loopback(self.0.clone()).await);
        let tasks =
            Table::<AwsAccount, EmptyEntity>::new("json1/tasks:logs/Tasks.ListTasks", aws.clone())
                .with_id_column("id")
                .with_column_of::<TimeDelta>("len");
        aws.vista_factory().from_table(tasks).unwrap()
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _vista: &Vista, _id: &str) -> Result<Stored> {
        Err(error!("the AWS driver takes no writes"))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let of = |ms: i64| duration(&TimeDelta::milliseconds(ms));
        let cells = [
            (json!("02:00:00.5"), of(7_200_500)),
            (json!("4d 4h"), of(360_000_000)),
            (json!("-00:05:00"), of(-300_000)),
            (json!("45m"), of(2_700_000)),
            (json!("PT2H"), of(7_200_000)),
            (json!("-PT10M"), of(-600_000)),
            (json!("10:00:00"), of(36_000_000)),
            (json!(null), CborValue::Null),
            (json!(""), CborValue::Null),
        ];
        let rows: Vec<_> = cells
            .iter()
            .enumerate()
            .map(|(i, (cell, _))| json!({ "id": format!("f{i}"), "len": cell }))
            .collect();
        self.reply(&rows);
        Ok(cells
            .into_iter()
            .map(|(cell, reads_as)| Foreign::new("len", cell.to_string(), reads_as))
            .collect())
    }

    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        self.reply(&[json!({ "id": "u0", "len": 5400 })]);
        Ok(Some("5400".to_string()))
    }

    /// The driver refuses every aggregate.
    async fn total(&self, _vista: &Vista, _op: &str) -> Result<Option<CborValue>> {
        Ok(None)
    }
}

#[tokio::test]
async fn aws_durations_contract() {
    let tasks = Durations(Arc::default());
    let vista = tasks.fresh().await;
    for missing in [Capability::Insert, Capability::FilterOps, Capability::Order] {
        assert!(!vista.capabilities().has(missing), "{missing:?}");
    }
    contract::check_durations(&tasks).await;

    let vista = tasks.fresh().await;
    tasks.seed_foreign(&vista).await.unwrap();
    let mut found = Vec::new();
    for none in [CborValue::Null, "".into()] {
        let equal = vista.clone().with_condition("len", FilterOp::Eq, none);
        let rows = equal.unwrap().list_values().await.unwrap();
        found.push(rows.into_keys().collect::<Vec<_>>());
    }
    assert_eq!(found[0], found[1]);
}

#[tokio::test]
async fn aws_transactions_hold_the_contract_offline() {
    let url = loopback(Arc::new(Mutex::new(LIST_USERS.to_string()))).await;
    let aws = AwsAccount::new("AKID", "secret", "us-east-1").with_endpoint(url);
    let users = aws
        .vista_factory()
        .from_table(iam::users_table(aws.clone()))
        .unwrap();
    timeout(
        Duration::from_secs(4),
        contract::check_transactions(&Account(users)),
    )
    .await
    .expect("the offline transactions contract ran out of time")
}
