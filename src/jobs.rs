//! Optional, bilingual hiring details on the public Jobs feed.
use crate::{ai, clock::Day, db::Db, error::Result, fetch, topics::Topic};
use serde_json::{Value, json};

pub(crate) const TOPIC: &str = "jobs";

pub(crate) fn is_jobs(topic: &Topic) -> bool {
    topic.id == TOPIC && topic.owner_user_id.is_none()
}

pub(crate) const FOCUS: &str = "每条只写一个可核实的具体岗位，source 填招聘企业，链接直达职位原文。保留完整的中英文标题和摘要。job.zh 和 job.en 分别用中英文写岗位名 role、工作地点或远程范围 location、一句话技术任务 task、硬性要求 required、加分项 preferred。只写原文明确说明的要求，区分必备、任选与优先条件，未说明的字段用空字符串。job.skills 只列原文要求或优先的具体技能、技术与工具，使用通用英文名（如 Rust、CUDA、C++），不含企业、职位、地点和泛称。不得根据业务方向推断技能。";

const FIELDS: [(&str, usize); 5] = [
    ("role", 140),
    ("location", 140),
    ("task", 240),
    ("required", 480),
    ("preferred", 320),
];

pub(crate) fn schema(mut base: Value) -> Value {
    let fields = FIELDS
        .iter()
        .map(|(key, _)| (key.to_string(), json!({"type":"string"})))
        .collect();
    let text = ai::object(Value::Object(fields));
    let item = &mut base["properties"]["items"]["items"];
    item["required"]
        .as_array_mut()
        .expect("item schema")
        .push(json!("job"));
    item["properties"]["job"] = ai::object(json!({
        "zh": text,
        "en": text,
        "skills": {"type":"array", "items":{"type":"string"}, "maxItems": 12},
    }));
    base
}

/// Keep a usable story even if its optional breakdown is incomplete. Whitelist
/// each field so no other response metadata becomes public.
pub(crate) fn details(raw: &Value) -> Option<Value> {
    let mut job = json!({});
    for lang in ["zh", "en"] {
        for (field, limit) in FIELDS {
            let value = fetch::words(raw[lang][field].as_str()?, limit);
            if !value.is_empty() {
                job[lang][field] = Value::String(value);
            }
        }
        if job[lang]["role"].is_null() || job[lang]["task"].is_null() {
            return None;
        }
    }
    let mut skills = Vec::<String>::new();
    for entry in raw["skills"].as_array()? {
        let name = fetch::words(entry.as_str()?, 60);
        if !name.is_empty() && !skills.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            skills.push(name);
            if skills.len() == 12 {
                break;
            }
        }
    }
    job["skills"] = json!(skills);
    Some(job)
}

/// Compare two seven-day windows ending today in Beijing, regardless of which
/// results page the reader has loaded. Never count private or hidden stories.
pub(crate) async fn trends(db: &impl Db, today: Day) -> Result<Option<Value>> {
    db.optional_value(
        r#"
        WITH roles AS (
            SELECT i.id, i.day >= $1::date - 6 AS recent, i.job->'skills' AS skills
            FROM items i JOIN topics t ON t.id = i.topic_id
            WHERE t.id = $2 AND t.enabled AND t.visible AND t.owner_user_id IS NULL
              AND NOT i.hidden AND i.day BETWEEN $1::date - 13 AND $1
              AND jsonb_array_length(i.job->'skills') > 0
        ), mentions AS (
            SELECT min(skill COLLATE "C") AS name, count(DISTINCT id) FILTER (WHERE recent) AS recent,
                   count(DISTINCT id) FILTER (WHERE NOT recent) AS previous
            FROM roles CROSS JOIN LATERAL jsonb_array_elements_text(skills) AS skill
            GROUP BY lower(skill)
            ORDER BY recent DESC, previous DESC, name
            LIMIT 10
        )
        SELECT jsonb_build_object(
            'recent', count(*) FILTER (WHERE recent),
            'previous', count(*) FILTER (WHERE NOT recent),
            'skills', (SELECT jsonb_agg(m ORDER BY m.recent DESC, m.previous DESC, m.name) FROM mentions m)
        )
        FROM roles HAVING bool_or(recent)
        "#,
        &[&today, &TOPIC],
    ).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn role() -> Value {
        let text = json!({
            "role": "  Engineer ", "location": "", "task": "Design chips",
            "required": "  C++  ", "preferred": "", "extra": "private"
        });
        json!({"zh": text, "en": text, "skills": ["C++", " Rust ", "rust", "", "CUDA"]})
    }

    #[test]
    fn keeps_only_explicit_fields_and_distinct_skills() {
        let job = details(&role()).unwrap();
        assert_eq!(job["skills"], json!(["C++", "Rust", "CUDA"]));
        assert_eq!(
            job["zh"],
            json!({"role":"Engineer", "task":"Design chips", "required":"C++"})
        );
        assert_eq!(job["en"], job["zh"]);
    }

    #[test]
    fn incomplete_breakdowns_fall_back_to_the_story() {
        let mut raw = role();
        raw["en"]["task"] = json!("  ");
        assert!(details(&raw).is_none());
        assert!(details(&Value::Null).is_none());
        raw["en"]["task"] = json!("设计".repeat(240));
        raw["skills"] = json!((0..20).map(|i| i.to_string()).collect::<Vec<_>>());
        let job = details(&raw).unwrap();
        assert_eq!(job["en"]["task"].as_str().unwrap().chars().count(), 240);
        assert_eq!(job["skills"].as_array().unwrap().len(), 12);
    }

    /// Use the daily feed's disposable database without changing its topics.
    pub(crate) async fn check_trends(state: &crate::state::AppState) {
        let mut connection = state.pool.get().await.unwrap();
        let tx = connection.transaction().await.unwrap();
        let today = Day::today();
        tx.run(
            "INSERT INTO topics (id, name, brief) VALUES ('jobs', '工作', 'Jobs')",
            &[],
        )
        .await
        .unwrap();
        tx.run(
            r#"INSERT INTO items (id, topic_id, day, fingerprint, title, summary, url, hidden, job)
               SELECT gen_random_uuid(), 'jobs', $1::date - age, sha256(int4send(age)), 'Role', '', '', hidden, job::jsonb
               FROM (VALUES (0, false, '{"skills":["Rust","Rust","CUDA"]}'),
                            (1, true,  '{"skills":["Hidden"]}'),
                            (2, false, NULL),
                            (3, false, '{"skills":[]}'),
                            (6, false, '{"skills":["rust"]}'),
                            (7, false, '{"skills":["CUDA"]}'),
                            (13,false, '{"skills":["Rust"]}'),
                            (14,false, '{"skills":["Old"]}')) AS roles(age, hidden, job)"#,
            &[&today],
        ).await.unwrap();
        let counts = trends(&tx, today).await.unwrap().unwrap();
        assert_eq!(
            counts,
            json!({
                "recent":2, "previous":2, "skills":[
                    {"name":"Rust","recent":2,"previous":1},
                    {"name":"CUDA","recent":1,"previous":1}
                ]
            })
        );
        assert!(trends(&tx, today + 7).await.unwrap().is_none());
        tx.run("UPDATE topics SET visible = false WHERE id = 'jobs'", &[])
            .await
            .unwrap();
        assert!(trends(&tx, today).await.unwrap().is_none());
        tx.rollback().await.unwrap();
    }
}
