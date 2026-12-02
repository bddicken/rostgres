//! src/backend/executor: the executor.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod execAsync;
pub mod execCurrent;
pub mod execJunk;
pub mod execScan;
pub mod instrument;
pub mod nodeBitmapAnd;
pub mod nodeBitmapOr;
pub mod nodeCtescan;
pub mod nodeCustom;
pub mod nodeGroup;
pub mod nodeLockRows;
pub mod nodeMaterial;
pub mod nodeMergeAppend;
pub mod nodeNamedtuplestorescan;
pub mod nodeNestloop;
pub mod nodeProjectSet;
pub mod nodeRecursiveunion;
pub mod nodeResult;
pub mod nodeSamplescan;
pub mod nodeSubqueryscan;
pub mod nodeUnique;
pub mod nodeValuesscan;
pub mod nodeWorktablescan;
pub mod tqueue;
pub mod tstoreReceiver;
