//! Digests: `md5` and the SHA-2 family. SHA-2 is the crypto module's.

use super::kernel::Bytea;
use super::string::put;
use super::table;

table! {
    3419 "sha224" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha224(b), out);
    3420 "sha256" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha256(b), out);
    3421 "sha384" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha384(b), out);
    3422 "sha512" (b: Bytea) -> Bytea |out| = put(&pscale_crypto::sha512(b), out);
}
