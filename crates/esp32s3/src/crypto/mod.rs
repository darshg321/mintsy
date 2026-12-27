//! Crypto accelerators: SHA (TRM chapter 20), AES (19), RSA (22). Results are there as soon as the operation is started.
//! HMAC and digital signature need keys burnt into eFuse and have no model. Owner: espsoc.
mod aes;
mod bignum;
mod rsa;
mod sha;

pub(crate) use aes::Aes;
pub(crate) use rsa::Rsa;
pub(crate) use sha::Sha;
