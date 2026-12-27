//! AWS API wrapper for Vantage — incubating.
//!
//! Treat AWS API endpoints as Vantage `TableSource`s. Build an
//! [`AwsAccount`], hand it to a `Table`, and encode the operation in
//! the table name as `{protocol}/{array_key}:{service}/{target}`:
//!
//! ```text
//! json1/logGroups:logs/Logs_20140328.DescribeLogGroups
//!   │       │      │    └── X-Amz-Target header value
//!   │       │      └─────── service code (also URL hostname segment)
//!   │       └────────────── response field that holds the row array
//!   └────────────────────── wire protocol
//!
//! query/Users:iam/2010-05-08.ListUsers
//!   │     │    │     │
//!   │     │    │     └── "VERSION.Action" — both go in the form body
//!   │     │    └──────── service code (also URL hostname segment)
//!   │     └───────────── response element name (Query lists wrap in <member>)
//!   └─────────────────── wire protocol
//! ```
//!
//! Two protocols ship today: **JSON-1.1** for CloudWatch, ECS, KMS,
//! DynamoDB control-plane, etc.; and **Query** (form-encoded request,
//! XML response) for IAM, STS, EC2, ELBv1, SES, etc. Both are routed
//! through the same `AwsAccount` `TableSource`, so relations span
//! services and protocols freely.
//!
//! Conditions on the table fold into the request body. v0 is
//! read-only; writes arrive later. The CloudWatch Logs and ECS list
//! endpoints auto-paginate through `nextToken` until exhausted; cap
//! the walk via [`AwsAccount::with_max_pages`] if you need to. Other
//! protocols (Query/IAM, REST-XML/S3, REST-JSON/Lambda) are still
//! single-page — they'll need their own walk implementations.
//!
//! Ready-made models live under [`models`] if you want to skip the
//! table-name dance and start querying.
//!
//! ```no_run
//! # use vantage_aws::{AwsAccount, eq};
//! # use vantage_table::table::Table;
//! # use vantage_types::EmptyEntity;
//! # async fn run() -> vantage_core::Result<()> {
//! // env vars first, falling back to ~/.aws/credentials [default]
//! let aws = AwsAccount::from_default()?;
//!
//! let mut groups: Table<AwsAccount, EmptyEntity> = Table::new(
//!     "json1/logGroups:logs/Logs_20140328.DescribeLogGroups",
//!     aws,
//! );
//! groups.add_condition(eq("logGroupNamePrefix", "/aws/lambda/"));
//! # Ok(()) }
//! ```

mod account;
mod condition;
mod dispatch;
mod durations;
mod impls;
mod json1;
mod json10;
mod operation;
mod query;
mod restjson;
mod restxml;
mod unavailable;

pub mod dynamodb;
pub mod models;
pub mod sign;
pub mod types;
pub mod vista;

pub use account::AwsAccount;
pub use condition::{AwsCondition, eq, in_};
pub use operation::AwsOperation;
pub use types::{AnyAwsType, Arn, AwsDateTime, typed_records, untyped_records};

/// Common imports for working with vantage-aws.
///
/// ```
/// use vantage_aws::prelude::*;
/// ```
pub mod prelude {
    pub use std::process::Termination;
    pub use vantage_core::{Context, Result as VantageResult, VantageError};
    pub use vantage_dataset::{
        InsertableDataSet, ReadableDataSet, ReadableValueSet, WritableDataSet, WritableValueSet,
    };
    pub use vantage_table::cbor_ext::CborValueExt;
    pub use vantage_table::column::core::Column;
    pub use vantage_table::pagination::Pagination;
    pub use vantage_table::table::Table;
    pub use vantage_table::traits::table_source::TableSource;
    pub use vantage_types::{Entity, entity};

    pub use crate::AwsAccount;
    pub use crate::condition::{AwsCondition, eq, in_};
    pub use crate::models::s3;
    pub use crate::types::{AnyAwsType, AwsDateTime};
}

#[doc(hidden)]
pub mod __test_support {
    //! Internal hooks for integration tests under `tests/`. Not part of
    //! the public API.
    pub use crate::sign::{SignedHeader, sign_v4};
}
