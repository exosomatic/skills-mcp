// @generated-style table definitions, kept in sync with migrations/ by hand.

diesel::table! {
    skills (id) {
        id -> Int8,
        path -> Text,
        name -> Text,
        description -> Text,
        frontmatter -> Jsonb,
        created_by -> Nullable<Text>,
        updated_by -> Nullable<Text>,
        managed -> Bool,
    }
}

diesel::table! {
    skill_files (id) {
        id -> Int8,
        skill_id -> Int8,
        file_path -> Text,
        mime_type -> Text,
        digest -> Text,
        size -> Int8,
        object_key -> Text,
        updated_by -> Nullable<Text>,
    }
}

diesel::table! {
    skill_sources (source_id) {
        source_id -> Text,
        updated_at -> Timestamptz,
    }
}

diesel::table! {
    skill_file_sources (skill_id, file_path, source_id) {
        skill_id -> Int8,
        file_path -> Text,
        source_id -> Text,
        digest -> Text,
    }
}

diesel::table! {
    skill_source_skills (skill_id, source_id) {
        skill_id -> Int8,
        source_id -> Text,
        editable -> Bool,
    }
}

diesel::table! {
    api_keys (id) {
        id -> Int8,
        name -> Text,
        key_hash -> Text,
        scopes -> Array<Text>,
        created_at -> Timestamptz,
        revoked_at -> Nullable<Timestamptz>,
        created_by -> Nullable<Text>,
    }
}

diesel::joinable!(skill_files -> skills (skill_id));
diesel::joinable!(skill_file_sources -> skills (skill_id));
diesel::joinable!(skill_source_skills -> skills (skill_id));
diesel::allow_tables_to_appear_in_same_query!(
    skills,
    skill_files,
    skill_sources,
    skill_file_sources,
    skill_source_skills
);

diesel::table! {
    login_requests (state_hash) {
        state_hash -> Text,
        verifier -> Text,
        next -> Text,
        expires_at -> Int8,
    }
}

diesel::table! {
    sessions (id_hash) {
        id_hash -> Text,
        principal_name -> Text,
        scopes -> Array<Text>,
        api_key_name -> Nullable<Text>,
        access_token -> Nullable<Text>,
        refresh_token -> Nullable<Text>,
        access_expires_at -> Nullable<Int8>,
        expires_at -> Int8,
    }
}
