//! API keys: creating, listing and revoking them, and checking a bearer key on each request.
//!
//! A key is `sk_` followed by 64 random hex digits. Only its SHA-256 is stored, so the plain key
//! is shown once, when it is created.

use async_trait::async_trait;
use diesel::prelude::*;
use diesel::result::{DatabaseErrorKind, Error as DieselError};
use diesel_async::RunQueryDsl;
use skills_core::auth::hash_key;
use skills_core::auth::{KeyError, KeyInfo};
use skills_core::{AuthError, Authenticator, BoxError, Principal, Scope};

use crate::schema::api_keys;
use crate::{PgSkillStore, to_box};

const KEY_PREFIX: &str = "sk_";
const MAX_NAME_LEN: usize = 64;

/// A new random key. Two v4 UUIDs from the OS random source give 244 bits of entropy.
pub fn generate_key() -> String {
    format!(
        "{KEY_PREFIX}{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn check_name(name: &str) -> Result<(), KeyError> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(KeyError::Invalid(format!(
            "a key name must be 1 to {MAX_NAME_LEN} characters"
        )));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(KeyError::Invalid(
            "a key name may use only letters, digits, '-', '_' and '.'".into(),
        ));
    }
    Ok(())
}

/// Scopes in a stable order with duplicates removed. At least one is required.
pub fn normalize_scopes(scopes: &[Scope]) -> Result<Vec<Scope>, KeyError> {
    let mut out = Vec::new();
    for scope in [Scope::Read, Scope::Write, Scope::Admin] {
        if scopes.contains(&scope) {
            out.push(scope);
        }
    }
    if out.is_empty() {
        return Err(KeyError::Invalid("a key needs at least one scope".into()));
    }
    Ok(out)
}

#[async_trait]
impl skills_core::auth::KeyAdmin for PgSkillStore {
    async fn create_key(
        &self,
        name: &str,
        scopes: &[Scope],
        created_by: &str,
    ) -> Result<String, KeyError> {
        PgSkillStore::create_api_key(self, name, scopes, created_by).await
    }

    async fn list_keys(&self) -> Result<Vec<KeyInfo>, BoxError> {
        PgSkillStore::list_api_keys(self).await
    }

    async fn revoke_key(&self, name: &str) -> Result<bool, BoxError> {
        PgSkillStore::revoke_api_key(self, name).await
    }
}

impl PgSkillStore {
    /// Creates a key named `name` with `scopes` and returns the plain key. The key is not stored,
    /// so the caller must show it to the operator now. `created_by` records who made it.
    pub async fn create_api_key(
        &self,
        name: &str,
        scopes: &[Scope],
        created_by: &str,
    ) -> Result<String, KeyError> {
        check_name(name)?;
        let scopes: Vec<String> = normalize_scopes(scopes)?
            .into_iter()
            .map(|s| s.as_str().to_string())
            .collect();
        let key = generate_key();
        let hash = hash_key(&key);
        let mut conn = self
            .conn()
            .await
            .map_err(|e| KeyError::Backend(e.to_string()))?;
        let inserted = diesel::insert_into(api_keys::table)
            .values((
                api_keys::name.eq(name),
                api_keys::key_hash.eq(&hash),
                api_keys::scopes.eq(&scopes),
                api_keys::created_by.eq(created_by),
            ))
            .execute(&mut conn)
            .await;
        match inserted {
            Ok(_) => Ok(key),
            Err(DieselError::DatabaseError(DatabaseErrorKind::UniqueViolation, _)) => {
                Err(KeyError::Exists(name.to_string()))
            }
            Err(e) => Err(KeyError::Backend(e.to_string())),
        }
    }

    /// Lists every key, revoked ones included, ordered by name.
    pub async fn list_api_keys(&self) -> Result<Vec<KeyInfo>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let rows: Vec<(String, Vec<String>, Option<String>, bool)> = api_keys::table
            .select((
                api_keys::name,
                api_keys::scopes,
                api_keys::created_by,
                diesel::dsl::sql::<diesel::sql_types::Bool>("revoked_at IS NOT NULL"),
            ))
            .order(api_keys::name.asc())
            .load(&mut conn)
            .await
            .map_err(to_box)?;
        Ok(rows
            .into_iter()
            .map(|(name, scopes, created_by, revoked)| KeyInfo {
                name,
                scopes: scopes.iter().filter_map(|s| Scope::parse(s)).collect(),
                created_by,
                revoked,
            })
            .collect())
    }

    /// Revokes the key named `name`. Returns `false` if there is no active key by that name.
    pub async fn revoke_api_key(&self, name: &str) -> Result<bool, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let updated = diesel::update(
            api_keys::table
                .filter(api_keys::name.eq(name))
                .filter(api_keys::revoked_at.is_null()),
        )
        .set(api_keys::revoked_at.eq(diesel::dsl::now))
        .execute(&mut conn)
        .await
        .map_err(to_box)?;
        if updated > 0 {
            // Sessions made from the key end with it.
            diesel::delete(
                crate::schema::sessions::table
                    .filter(crate::schema::sessions::api_key_name.eq(name)),
            )
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        }
        Ok(updated > 0)
    }

    /// How many keys are active. Startup refuses to serve when this is zero, since nothing could
    /// authenticate.
    pub async fn active_api_key_count(&self) -> Result<i64, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        api_keys::table
            .filter(api_keys::revoked_at.is_null())
            .count()
            .get_result(&mut conn)
            .await
            .map_err(to_box)
    }
}

#[async_trait]
impl Authenticator for PgSkillStore {
    async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
        if !bearer.starts_with(KEY_PREFIX) {
            return Err(AuthError::Unauthenticated);
        }
        let hash = hash_key(bearer);
        let mut conn = self
            .conn()
            .await
            .map_err(|e| AuthError::Backend(to_box(e)))?;
        let row: Option<(String, Vec<String>)> = api_keys::table
            .filter(api_keys::key_hash.eq(&hash))
            .filter(api_keys::revoked_at.is_null())
            .select((api_keys::name, api_keys::scopes))
            .first(&mut conn)
            .await
            .optional()
            .map_err(|e| AuthError::Backend(to_box(e)))?;
        let (name, scopes) = row.ok_or(AuthError::Unauthenticated)?;
        Ok(Principal {
            name,
            scopes: scopes.iter().filter_map(|s| Scope::parse(s)).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_are_prefixed_and_unique() {
        let a = generate_key();
        let b = generate_key();
        assert!(a.starts_with("sk_"));
        assert_eq!(a.len(), 3 + 64);
        assert_ne!(a, b);
    }

    #[test]
    fn hash_is_stable_hex_sha256() {
        assert_eq!(
            hash_key(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_ne!(hash_key("sk_a"), hash_key("sk_b"));
    }

    #[test]
    fn names_are_restricted() {
        assert!(check_name("ci-deploy.prod_1").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name("has space").is_err());
        assert!(check_name(&"x".repeat(MAX_NAME_LEN + 1)).is_err());
    }

    #[test]
    fn scopes_are_deduplicated_and_required() {
        assert_eq!(
            normalize_scopes(&[Scope::Write, Scope::Read, Scope::Write]).unwrap(),
            [Scope::Read, Scope::Write]
        );
        assert!(normalize_scopes(&[]).is_err());
    }
}
