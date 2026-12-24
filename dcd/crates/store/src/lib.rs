//! The SQLite database: opening and migrating the file of any 1.x version, one
//! writer thread that groups what it receives into transactions, read-only
//! connections, and backups.
//!
//! Neither reading nor writing makes the caller wait. Both give a [`Pending`],
//! which is a future; [`Pending::wait`] is for threads that may block.
//!
//! ```no_run
//! # use dcd_store::{Batch, Store};
//! # async fn example(store: Store, row: dcd_store::TaskRow) -> Result<(), dcd_store::Error> {
//! let hash = row.hash.clone();
//! let mut batch = Batch::new();
//! batch.put_task(row);
//! let line = batch.add_log(&hash, 1_700_000_000, "Added");
//! let done = store.write(batch).await?;
//! assert_eq!(done.rows(line), 1);
//! let log = store.read(move |db| db.task_log(&hash, 100)).await?;
//! # Ok(()) }
//! ```
//!
//! - A [`Batch`] is applied as a whole or not at all, and a batch that cannot
//!   be applied does not harm the others in its transaction. Whoever wrote it
//!   learns of it and keeps what is not stored; the log has a line too.
//! - Batches are applied in the order in which they were given to
//!   [`Store::write`]. A read sees every batch that was reported as written
//!   before the read was asked for.
//! - Times are unix seconds and come from the caller.
//! - Columns that hold JSON ([`TaskRow::options`] and the like) are passed as
//!   the text they are, so that whoever reads them decides what happens to keys
//!   this version does not know.
//!
//! The rows are those of 1.5.1, which has to be able to open the file again:
//! nothing is changed in its tables. What is new is in tables of its own,
//! numbered by the meta key `schema_minor`.

#![forbid(unsafe_code)]

mod database;
mod error;
mod faults;
mod pending;
mod schema;
mod store;
mod tables;
mod writer;

#[cfg(test)]
mod tests;

pub use database::Db;
pub use error::Error;
pub use faults::Faults;
pub use pending::Pending;
pub use schema::SCHEMA_VERSION;
pub use store::Store;
pub use tables::accounts::AccountRow;
pub use tables::census::Census;
pub use tables::channels::{
    AdapterRow, ChannelRow, Delivered, DeliveryRow, LinkRow, NewDelivery, PairCodeRow,
};
pub use tables::events::{EventRow, NewEvent};
pub use tables::tasks::{EngineOpRow, FileRow, LogRow, NewEngineOp, SourceRow, TaskRow};
pub use tables::tokens::{AuditRow, TokenRow, TokenUse};
pub use tables::users::UserRow;
pub use writer::{Applied, Batch, Op};
