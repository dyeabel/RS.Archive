//! Maintainer tool for signed updates. The password always comes from `UPDATE_KEY_PASSWORD`.
//!
//! `keygen <secret-key-file>`  create a key pair and embed its public half in the app
//! `sign <file> <version>`     sign with the key in `UPDATE_SECRET_KEY`, write `<file>.minisig`

use minisign::{KeyAlgorithm, KeyPair, SecretKeyBox};
use std::error::Error;
use std::fs;
use std::io::Write;

const PUBLIC_KEY_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/update-key.pub");
const PUBLIC_KEY: &str = include_str!("../src/update-key.pub");

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let password = std::env::var("UPDATE_KEY_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty())
        .ok_or("UPDATE_KEY_PASSWORD is not set")?;
    match args[..] {
        ["keygen", path] => {
            let KeyPair { pk, sk } =
                KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some(password))?;
            // `create_new`: losing an existing key would cut off all installed copies.
            fs::File::create_new(path)?.write_all(sk.to_box(None)?.into_string().as_bytes())?;
            fs::write(PUBLIC_KEY_FILE, pk.to_base64() + "\n")?;
            println!("Secret key: {path}\nPublic key: {PUBLIC_KEY_FILE}");
        }
        ["sign", file, version] => {
            let secret = std::env::var("UPDATE_SECRET_KEY")?;
            let sk = SecretKeyBox::from_string(&secret)?.into_secret_key(Some(password))?;
            let data = fs::read(file)?;
            let comment = format!("RustyRAR {version}");
            let signature =
                minisign::sign(None, &sk, &data[..], Some(&comment), None)?.into_string();
            // A release that the app would refuse must fail here, not at the users.
            minisign_verify::PublicKey::from_base64(PUBLIC_KEY.trim())?.verify(
                &data,
                &minisign_verify::Signature::decode(&signature)?,
                false,
            )?;
            fs::write(format!("{file}.minisig"), signature)?;
            println!("Signed {file} as {comment}");
        }
        _ => {
            return Err(
                "usage: release_key keygen <secret-key-file> | sign <file> <version>".into(),
            );
        }
    }
    Ok(())
}
