//! src/backend/executor: the executor.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod execAmi;
pub mod execAsync;
pub mod execCurrent;
pub mod execGrouping;
pub mod execIndexing;
pub mod execJunk;
pub mod execMain;
pub mod execParallel;
pub mod execPartition;
pub mod execProcnode;
pub mod execReplication;
pub mod execSRF;
pub mod execScan;
pub mod execUtils;
pub mod functions;
pub mod instrument;
pub mod nodeAppend;
pub mod nodeBitmapAnd;
pub mod nodeBitmapHeapscan;
pub mod nodeBitmapIndexscan;
pub mod nodeBitmapOr;
pub mod nodeCtescan;
pub mod nodeCustom;
pub mod nodeForeignscan;
pub mod nodeFunctionscan;
pub mod nodeGather;
pub mod nodeGatherMerge;
pub mod nodeGroup;
pub mod nodeHashjoin;
pub mod nodeIncrementalSort;
pub mod nodeIndexonlyscan;
pub mod nodeIndexscan;
pub mod nodeLimit;
pub mod nodeLockRows;
pub mod nodeMaterial;
pub mod nodeMemoize;
pub mod nodeMergeAppend;
pub mod nodeMergejoin;
pub mod nodeNamedtuplestorescan;
pub mod nodeNestloop;
pub mod nodeProjectSet;
pub mod nodeRecursiveunion;
pub mod nodeResult;
pub mod nodeSamplescan;
pub mod nodeSeqscan;
pub mod nodeSetOp;
pub mod nodeSort;
pub mod nodeSubplan;
pub mod nodeSubqueryscan;
pub mod nodeTableFuncscan;
pub mod nodeTidrangescan;
pub mod nodeTidscan;
pub mod nodeUnique;
pub mod nodeValuesscan;
pub mod nodeWindowAgg;
pub mod nodeWorktablescan;
pub mod spi;
pub mod tqueue;
pub mod tstoreReceiver;
