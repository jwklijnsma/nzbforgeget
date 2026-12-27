//! The admin commands and the health check.

use std::time::Duration;

use laravel::console::{Console, command};
use laravel::db::{self, col, values};
use laravel::http::client;

use crate::jobs::{key_hash, random_hex};
use crate::schema;
use crate::settings::{Settings, env, low_memory};

/// Create the tables and folders when they are missing, and the first admin.
#[command("db:init")]
pub async fn init(console: &mut Console) -> laravel::Result<u8> {
    schema::create().await?;
    Settings::from_env().create_dirs()?;
    console.success("The tables and folders are there.");
    if low_memory(env("LOW_MEMORY").as_deref()) {
        console.info("Low-memory mode is on (LOW_MEMORY=0 switches it off).");
    }
    if db::table("users").count().await? == 0 {
        let chosen = env("ADMIN_KEY").map(|key| key.trim().to_string());
        if let Some(problem) = chosen.as_deref().and_then(admin_key_problem) {
            console.error(format!(
                "ADMIN_KEY {problem}. Set a long random value (openssl rand -hex 16) or remove it."
            ));
            return Ok(1);
        }
        let generated = chosen.is_none();
        let key = match chosen {
            Some(key) => key,
            None => random_hex(16)?,
        };
        db::table("users")
            .insert(values! { username: "admin", key_hash: key_hash(&key), is_admin: true })
            .await?;
        // A generated key is shown once, here; one you chose is never written out.
        if generated {
            console.info(format!("Created the admin user, API key: {key}"));
        } else {
            console.info("Created the admin user with the API key from ADMIN_KEY.");
        }
    }
    Ok(0)
}

/// Why ADMIN_KEY can't be the first admin's API key.
pub fn admin_key_problem(key: &str) -> Option<&'static str> {
    let lower = key.to_lowercase();
    if key.len() < 12 {
        Some("is shorter than 12 characters")
    } else if ["change-me", "changeme", "replace-me", "your-key", "example"]
        .iter()
        .any(|placeholder| lower.starts_with(placeholder))
    {
        Some("is still the placeholder from the example file")
    } else {
        None
    }
}

/// User names are also the NZBGet user name, where a colon separates name and key.
fn username_ok(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Create a user and print its API key.
#[command("create-user")]
pub async fn create_user(
    name: String,
    #[arg(long)] admin: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    if !username_ok(&name) {
        console.error("A user name is 1 to 64 letters, digits, dots, dashes or underscores.");
        return Ok(1);
    }
    let key = random_hex(16)?;
    db::table("users")
        .insert(values! { username: name.clone(), key_hash: key_hash(&key), is_admin: admin })
        .await?;
    console.info(format!("{name} API key: {key}"));
    Ok(0)
}

/// Give a user a new API key; the old one stops working at once.
#[command("rotate-key")]
pub async fn rotate_key(name: String, console: &mut Console) -> laravel::Result<u8> {
    let key = random_hex(16)?;
    let changed = db::table("users")
        .filter(col("username").eq(name.clone()))
        .update(values! { key_hash: key_hash(&key) })
        .await?;
    if changed == 0 {
        console.error(format!("No such user: {name}"));
        return Ok(1);
    }
    console.info(format!("{name} new API key: {key}"));
    Ok(0)
}

/// Remove a user. Their downloads stay until an admin removes them.
#[command("delete-user")]
pub async fn delete_user(name: String, console: &mut Console) -> laravel::Result<u8> {
    let removed = db::table("users")
        .filter(col("username").eq(name.clone()))
        .delete()
        .await?;
    if removed == 0 {
        console.error(format!("No such user: {name}"));
        return Ok(1);
    }
    // Marks of users that are gone, so a later user with the same number is not taken for one.
    crate::schema::statement("DELETE FROM sso_users WHERE user_id NOT IN (SELECT id FROM users)")
        .await?;
    console.success(format!("Removed {name}."));
    Ok(0)
}

/// List the users.
#[command("list")]
pub async fn list(console: &mut Console) -> laravel::Result<()> {
    let users: Vec<crate::jobs::User> = db::table("users").get().await?;
    for user in users {
        let role = if user.is_admin { " (admin)" } else { "" };
        console.info(format!("user {}{role}", user.username));
    }
    Ok(())
}

/// Ask the running server whether it answers: the container's health check.
#[command("health")]
pub async fn health(console: &mut Console) -> laravel::Result<u8> {
    let port = env("PORT").unwrap_or_else(|| "6789".into());
    let mut request =
        client::get(format!("http://127.0.0.1:{port}/healthz")).timeout(Duration::from_secs(25));
    // In production the server only answers for the names it knows.
    let configured = env("APP_URL").and_then(|url| client::reqwest::Url::parse(&url).ok());
    if let Some(host) = configured.as_ref().and_then(|url| url.host_str()) {
        request = request.header("Host", host);
    }
    match request.await {
        Ok(response) if response.successful() => Ok(0),
        Ok(response) => {
            console.error(format!("unhealthy: HTTP {}", response.status().as_u16()));
            Ok(1)
        }
        Err(error) => {
            console.error(format!("unhealthy: {error}"));
            Ok(1)
        }
    }
}
