use diesel::prelude::*;
use serde_json::Value;

use crate::schema::{skill_files, skills};

#[derive(Queryable, Selectable, Debug)]
#[diesel(table_name = skills)]
pub struct SkillRow {
    pub path: String,
    pub frontmatter: Value,
    pub managed: bool,
}

#[derive(Insertable, Debug)]
#[diesel(table_name = skills)]
pub struct NewSkill<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub frontmatter: &'a Value,
    pub created_by: &'a str,
    pub updated_by: &'a str,
}

#[derive(Queryable, Debug)]
pub struct FileContentRow {
    pub skill_path: String,
    pub file_path: String,
    pub mime_type: String,
    pub digest: String,
    pub size: i64,
    pub object_key: String,
}

#[derive(Insertable, Debug)]
#[diesel(table_name = skill_files)]
pub struct NewSkillFile<'a> {
    pub skill_id: i64,
    pub file_path: &'a str,
    pub mime_type: &'a str,
    pub digest: &'a str,
    pub size: i64,
    pub object_key: &'a str,
    pub updated_by: &'a str,
}
