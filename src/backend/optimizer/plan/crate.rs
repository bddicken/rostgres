//! src/backend/optimizer/plan: plan generation.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod analyzejoins;
pub mod createplan;
pub mod initsplan;
pub mod planagg;
pub mod planmain;
pub mod planner;
pub mod setrefs;
pub mod subselect;
