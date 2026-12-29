//! Creates the vault for the screenshots, see `packaging/screenshots/take.sh`.
//! Usage: sample_vault FOLDER SERVER_ID. Prints the IDs of the credentials.

use std::error::Error;

use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Credential, Secret, Vault};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(folder), Some(server)) = (args.next(), args.next()) else {
        return Err("usage: sample_vault FOLDER SERVER_ID".into());
    };
    let server: Id = server.parse()?;
    let vault = Vault::new(tokio::runtime::Handle::current(), Some(folder.into()));
    // Invented, and only for servers that are played by a script.
    vault.create("sample-master-password".into()).await?;
    for (name, user) in [("Deploy", "deploy"), ("Lab admin", "admin")] {
        let credential = Credential {
            name: name.into(),
            user: user.into(),
            secret: Secret::Password("sample".into()),
            is_own: false,
        };
        println!("{user}={}", vault.save(None, credential).await?);
    }
    vault.save_token(server, "nbt_sample.SAMPLE".into()).await?;
    Ok(())
}
