//! Browser sessions and the sign-ins in progress. The server keeps the provider tokens here, and the
//! browser holds only a random session id, stored as a hash.

use async_trait::async_trait;
use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use skills_core::auth::{LoginRequest, NewSession, SessionRow, SessionStore};
use skills_core::{BoxError, Scope};

use crate::schema::{login_requests, sessions};
use crate::{PgSkillStore, to_box};

/// The session columns, in the order `find_session` selects them.
type SessionColumns = (
    String,
    Vec<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    i64,
);

fn scope_names(scopes: &[Scope]) -> Vec<String> {
    scopes.iter().map(|s| s.as_str().to_string()).collect()
}

fn parse_scopes(names: &[String]) -> Vec<Scope> {
    names.iter().filter_map(|s| Scope::parse(s)).collect()
}

impl PgSkillStore {
    pub async fn create_session(&self, id_hash: &str, s: &NewSession) -> Result<(), BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        diesel::insert_into(sessions::table)
            .values((
                sessions::id_hash.eq(id_hash),
                sessions::principal_name.eq(&s.principal_name),
                sessions::scopes.eq(scope_names(&s.scopes)),
                sessions::api_key_name.eq(&s.api_key_name),
                sessions::access_token.eq(&s.access_token),
                sessions::refresh_token.eq(&s.refresh_token),
                sessions::access_expires_at.eq(s.access_expires_at),
                sessions::expires_at.eq(s.expires_at),
            ))
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        Ok(())
    }

    /// The session with this id hash, expired or not. Callers check `expires_at`.
    pub async fn find_session(&self, id_hash: &str) -> Result<Option<SessionRow>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let row: Option<SessionColumns> = sessions::table
            .filter(sessions::id_hash.eq(id_hash))
            .select((
                sessions::principal_name,
                sessions::scopes,
                sessions::api_key_name,
                sessions::access_token,
                sessions::refresh_token,
                sessions::access_expires_at,
                sessions::expires_at,
            ))
            .first(&mut conn)
            .await
            .optional()
            .map_err(to_box)?;
        Ok(row.map(
            |(
                principal_name,
                scopes,
                api_key_name,
                access_token,
                refresh_token,
                access_expires_at,
                expires_at,
            )| {
                SessionRow {
                    principal_name,
                    scopes: parse_scopes(&scopes),
                    api_key_name,
                    access_token,
                    refresh_token,
                    access_expires_at,
                    expires_at,
                }
            },
        ))
    }

    /// Replaces a session's provider tokens after a refresh.
    pub async fn update_session_tokens(
        &self,
        id_hash: &str,
        access_token: &str,
        refresh_token: Option<&str>,
        access_expires_at: i64,
        scopes: &[Scope],
    ) -> Result<(), BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let target = sessions::table.filter(sessions::id_hash.eq(id_hash));
        diesel::update(target)
            .set((
                sessions::access_token.eq(Some(access_token)),
                sessions::access_expires_at.eq(Some(access_expires_at)),
                sessions::scopes.eq(scope_names(scopes)),
            ))
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        // Providers may rotate refresh tokens, and may omit one when they do not.
        if let Some(refresh) = refresh_token {
            diesel::update(sessions::table.filter(sessions::id_hash.eq(id_hash)))
                .set(sessions::refresh_token.eq(Some(refresh)))
                .execute(&mut conn)
                .await
                .map_err(to_box)?;
        }
        Ok(())
    }

    pub async fn delete_session(&self, id_hash: &str) -> Result<(), BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        diesel::delete(sessions::table.filter(sessions::id_hash.eq(id_hash)))
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        Ok(())
    }

    pub async fn create_login_request(
        &self,
        state_hash: &str,
        request: &LoginRequest,
        expires_at: i64,
    ) -> Result<(), BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        diesel::insert_into(login_requests::table)
            .values((
                login_requests::state_hash.eq(state_hash),
                login_requests::verifier.eq(&request.verifier),
                login_requests::next.eq(&request.next),
                login_requests::expires_at.eq(expires_at),
            ))
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        Ok(())
    }

    /// Removes and returns a sign-in by its state hash. Each one can be taken only once, and an
    /// expired one is not returned.
    pub async fn take_login_request(
        &self,
        state_hash: &str,
        now: i64,
    ) -> Result<Option<LoginRequest>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let row: Option<(String, String, i64)> =
            diesel::delete(login_requests::table.filter(login_requests::state_hash.eq(state_hash)))
                .returning((
                    login_requests::verifier,
                    login_requests::next,
                    login_requests::expires_at,
                ))
                .get_result(&mut conn)
                .await
                .optional()
                .map_err(to_box)?;
        Ok(row
            .filter(|(_, _, expires_at)| *expires_at > now)
            .map(|(verifier, next, _)| LoginRequest { verifier, next }))
    }

    /// Deletes expired sessions and sign-ins. Returns how many sessions and sign-ins were removed.
    pub async fn purge_expired_sessions(&self, now: i64) -> Result<usize, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let sessions_removed = diesel::delete(sessions::table.filter(sessions::expires_at.le(now)))
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        let logins_removed =
            diesel::delete(login_requests::table.filter(login_requests::expires_at.le(now)))
                .execute(&mut conn)
                .await
                .map_err(to_box)?;
        Ok(sessions_removed + logins_removed)
    }
}

#[async_trait]
impl SessionStore for PgSkillStore {
    async fn create_session(&self, id_hash: &str, session: &NewSession) -> Result<(), BoxError> {
        PgSkillStore::create_session(self, id_hash, session).await
    }

    async fn find_session(&self, id_hash: &str) -> Result<Option<SessionRow>, BoxError> {
        PgSkillStore::find_session(self, id_hash).await
    }

    async fn update_session_tokens(
        &self,
        id_hash: &str,
        access_token: &str,
        refresh_token: Option<&str>,
        access_expires_at: i64,
        scopes: &[Scope],
    ) -> Result<(), BoxError> {
        PgSkillStore::update_session_tokens(
            self,
            id_hash,
            access_token,
            refresh_token,
            access_expires_at,
            scopes,
        )
        .await
    }

    async fn delete_session(&self, id_hash: &str) -> Result<(), BoxError> {
        PgSkillStore::delete_session(self, id_hash).await
    }

    async fn create_login_request(
        &self,
        state_hash: &str,
        request: &LoginRequest,
        expires_at: i64,
    ) -> Result<(), BoxError> {
        PgSkillStore::create_login_request(self, state_hash, request, expires_at).await
    }

    async fn take_login_request(
        &self,
        state_hash: &str,
        now: i64,
    ) -> Result<Option<LoginRequest>, BoxError> {
        PgSkillStore::take_login_request(self, state_hash, now).await
    }

    async fn purge_expired_sessions(&self, now: i64) -> Result<usize, BoxError> {
        PgSkillStore::purge_expired_sessions(self, now).await
    }
}
