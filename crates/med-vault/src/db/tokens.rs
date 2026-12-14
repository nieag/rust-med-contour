use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use med_vault_types::{ActorId, Role, VaultError, VaultResult};
use rand::rngs::OsRng;
use rusqlite::{OptionalExtension, params};

use super::audit::append_audit_tx;
use super::{AuthPrincipal, MetadataDb, map_db_err};

impl MetadataDb {
    pub fn has_any_active_tokens(&self) -> VaultResult<bool> {
        let guard = self.lock_conn()?;
        let count: i64 = guard
            .query_row(
                "SELECT COUNT(*) FROM api_tokens WHERE revoked = 0",
                [],
                |r| r.get(0),
            )
            .map_err(map_db_err)?;
        Ok(count > 0)
    }

    pub fn store_token(
        &self,
        raw_token: &str,
        actor: &ActorId,
        role: Role,
        label: &str,
        created_at: i64,
    ) -> VaultResult<()> {
        let token_id = token_lookup_key(raw_token);
        let salt = SaltString::generate(&mut OsRng);
        let token_hash = Argon2::default()
            .hash_password(raw_token.as_bytes(), &salt)
            .map_err(|e| VaultError::Database(format!("token hash error: {e}")))?
            .to_string();

        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO api_tokens (token_id, actor, role, label, token_hash, created_at, revoked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![
                token_id,
                actor.as_str(),
                role.as_str(),
                label,
                token_hash,
                created_at,
            ],
        )
        .map_err(map_db_err)?;
        append_audit_tx(
            &tx,
            actor.as_str(),
            "create_token",
            &token_id,
            &serde_json::json!({ "role": role, "label": label }),
            created_at,
        )?;
        tx.commit().map_err(map_db_err)
    }

    pub fn authenticate_token(&self, raw_token: &str) -> VaultResult<AuthPrincipal> {
        let token_id = token_lookup_key(raw_token);
        let guard = self.lock_conn()?;
        let row: Option<(String, String, String, i64)> = guard
            .query_row(
                "SELECT actor, role, token_hash, revoked FROM api_tokens WHERE token_id = ?1",
                params![token_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(map_db_err)?;

        let Some((actor_str, role_str, hash_str, revoked)) = row else {
            return Err(VaultError::Unauthorized("invalid bearer token".into()));
        };
        if revoked != 0 {
            return Err(VaultError::Unauthorized("bearer token revoked".into()));
        }
        let parsed = PasswordHash::new(&hash_str)
            .map_err(|e| VaultError::Database(format!("stored password hash invalid: {e}")))?;
        Argon2::default()
            .verify_password(raw_token.as_bytes(), &parsed)
            .map_err(|_| VaultError::Unauthorized("invalid bearer token".into()))?;

        Ok(AuthPrincipal {
            actor: ActorId::new(actor_str)?,
            role: Role::parse(&role_str)?,
        })
    }
}

fn token_lookup_key(raw_token: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"med-vault/token-id/v1");
    h.update(raw_token.as_bytes());
    let hex = h.finalize().to_hex();
    hex[..32].to_string()
}
