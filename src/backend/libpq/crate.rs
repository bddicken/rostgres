//! src/backend/libpq: the backend side of the client protocol and authentication.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod auth;
#[path = "auth-oauth.rs"]
pub mod auth_oauth;
#[path = "auth-sasl.rs"]
pub mod auth_sasl;
#[path = "auth-scram.rs"]
pub mod auth_scram;
#[path = "be-fe-helpers.rs"]
pub mod be_fe_helpers;
#[path = "be-fsstubs.rs"]
pub mod be_fsstubs;
#[cfg(ENABLE_GSS)]
#[path = "be-gssapi-common.rs"]
pub mod be_gssapi_common;
#[path = "be-secure.rs"]
pub mod be_secure;
#[path = "be-secure-common.rs"]
pub mod be_secure_common;
#[cfg(ENABLE_GSS)]
#[path = "be-secure-gssapi.rs"]
pub mod be_secure_gssapi;
#[cfg(USE_OPENSSL)]
#[path = "be-secure-openssl.rs"]
pub mod be_secure_openssl;
pub mod crypt;
pub mod hba;
pub mod ifaddr;
pub mod pqcomm;
pub mod pqformat;
pub mod pqmq;
pub mod pqsignal;
