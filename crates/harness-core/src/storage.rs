use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use thiserror::Error;

use crate::config::{AppConfig, ExecutionBackend};
use crate::events::{ChatMessage, MessageRole, RepoSummary, TaskSummary, ToolCallRecord};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config error: {0}")]
    Config(#[from] crate::config::ConfigError),
}

pub struct Storage {
    conn: Connection,
}

impl Storage {
    pub fn open_default() -> Result<Self, StorageError> {
        let data_dir = AppConfig::data_dir()?;
        std::fs::create_dir_all(&data_dir)?;
        let db_path = data_dir.join("harness.db");
        Self::open_path(&db_path)
    }

    pub fn open_path(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        let storage = Self { conn };
        storage.init_schema()?;
        Ok(storage)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let storage = Self { conn };
        storage.init_schema()?;
        Ok(storage)
    }

    fn init_schema(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS repos (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL UNIQUE,
                backend_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                repo_id TEXT NOT NULL,
                title TEXT NOT NULL,
                branch_name TEXT NOT NULL,
                worktree_path TEXT NOT NULL,
                created_at TEXT NOT NULL,
                FOREIGN KEY (repo_id) REFERENCES repos(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                reasoning_content TEXT,
                created_at TEXT NOT NULL,
                FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS tool_calls (
                call_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                arguments_json TEXT NOT NULL,
                summary TEXT NOT NULL,
                status TEXT NOT NULL,
                output TEXT,
                preview_diff TEXT,
                created_at TEXT NOT NULL,
                FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
            );
            "#,
        )?;
        // Safe migration for databases created in Phase 1 before reasoning_content existed.
        let _ = self
            .conn
            .execute("ALTER TABLE messages ADD COLUMN reasoning_content TEXT", []);
        Ok(())
    }

    pub fn upsert_repo(&self, repo: &RepoSummary) -> Result<RepoSummary, StorageError> {
        let backend_json = serde_json::to_string(&repo.backend)?;
        let root_str = repo.root_path.to_string_lossy().to_string();
        let now = chrono::Utc::now().to_rfc3339();

        if let Some(existing) = self.find_repo_by_path(&repo.root_path)? {
            return Ok(existing);
        }

        self.conn.execute(
            "INSERT INTO repos (id, name, root_path, backend_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![repo.id, repo.name, root_str, backend_json, now],
        )?;
        Ok(repo.clone())
    }

    pub fn find_repo_by_path(&self, root_path: &Path) -> Result<Option<RepoSummary>, StorageError> {
        let root_str = root_path.to_string_lossy().to_string();
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, root_path, backend_json FROM repos WHERE root_path = ?1")?;
        let row = stmt
            .query_row(params![root_str], |r| {
                let id: String = r.get(0)?;
                let name: String = r.get(1)?;
                let path: String = r.get(2)?;
                let backend_json: String = r.get(3)?;
                Ok((id, name, path, backend_json))
            })
            .optional()?;

        match row {
            Some((id, name, path, backend_json)) => {
                let backend: ExecutionBackend = serde_json::from_str(&backend_json)?;
                Ok(Some(RepoSummary {
                    id,
                    name,
                    root_path: PathBuf::from(path),
                    backend,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn get_repo(&self, repo_id: &str) -> Result<Option<RepoSummary>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, root_path, backend_json FROM repos WHERE id = ?1")?;
        let row = stmt
            .query_row(params![repo_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .optional()?;
        match row {
            Some((id, name, path, backend_json)) => Ok(Some(RepoSummary {
                id,
                name,
                root_path: PathBuf::from(path),
                backend: serde_json::from_str(&backend_json)?,
            })),
            None => Ok(None),
        }
    }

    pub fn update_repo_backend(
        &self,
        repo_id: &str,
        backend: &ExecutionBackend,
    ) -> Result<(), StorageError> {
        let backend_json = serde_json::to_string(backend)?;
        self.conn.execute(
            "UPDATE repos SET backend_json = ?1 WHERE id = ?2",
            params![backend_json, repo_id],
        )?;
        Ok(())
    }

    pub fn list_repos(&self) -> Result<Vec<RepoSummary>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, root_path, backend_json FROM repos ORDER BY created_at ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut repos = Vec::new();
        for row in rows {
            let (id, name, path, backend_json) = row?;
            repos.push(RepoSummary {
                id,
                name,
                root_path: PathBuf::from(path),
                backend: serde_json::from_str(&backend_json).unwrap_or_default(),
            });
        }
        Ok(repos)
    }

    pub fn delete_repo(&self, repo_id: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM repos WHERE id = ?1", params![repo_id])?;
        Ok(())
    }

    pub fn insert_task(&self, task: &TaskSummary) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO tasks (id, repo_id, title, branch_name, worktree_path, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                task.id,
                task.repo_id,
                task.title,
                task.branch_name,
                task.worktree_path.to_string_lossy().to_string(),
                task.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_task(&self, task_id: &str) -> Result<Option<TaskSummary>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, repo_id, title, branch_name, worktree_path, created_at FROM tasks WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![task_id], |r| {
                Ok(TaskSummary {
                    id: r.get(0)?,
                    repo_id: r.get(1)?,
                    title: r.get(2)?,
                    branch_name: r.get(3)?,
                    worktree_path: PathBuf::from(r.get::<_, String>(4)?),
                    created_at: r.get(5)?,
                })
            })
            .optional()?;
        Ok(row)
    }

    pub fn list_tasks(&self) -> Result<Vec<TaskSummary>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, repo_id, title, branch_name, worktree_path, created_at FROM tasks ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TaskSummary {
                id: r.get(0)?,
                repo_id: r.get(1)?,
                title: r.get(2)?,
                branch_name: r.get(3)?,
                worktree_path: PathBuf::from(r.get::<_, String>(4)?),
                created_at: r.get(5)?,
            })
        })?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn delete_task(&self, task_id: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM tasks WHERE id = ?1", params![task_id])?;
        Ok(())
    }

    pub fn rename_task(&self, task_id: &str, title: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE tasks SET title = ?1 WHERE id = ?2",
            params![title, task_id],
        )?;
        Ok(())
    }

    pub fn clear_thread(&self, task_id: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM messages WHERE task_id = ?1", params![task_id])?;
        self.conn
            .execute("DELETE FROM tool_calls WHERE task_id = ?1", params![task_id])?;
        Ok(())
    }

    pub fn upsert_message(&self, msg: &ChatMessage) -> Result<(), StorageError> {
        let role = role_to_str(msg.role);
        self.conn.execute(
            "INSERT INTO messages (id, task_id, role, content, reasoning_content, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET content = excluded.content, reasoning_content = excluded.reasoning_content",
            params![msg.id, msg.task_id, role, msg.content, msg.reasoning_content, msg.created_at],
        )?;
        Ok(())
    }

    pub fn list_messages(&self, task_id: &str) -> Result<Vec<ChatMessage>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task_id, role, content, reasoning_content, created_at FROM messages WHERE task_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![task_id], |r| {
            let role_s: String = r.get(2)?;
            Ok(ChatMessage {
                id: r.get(0)?,
                task_id: r.get(1)?,
                role: str_to_role(&role_s),
                content: r.get(3)?,
                reasoning_content: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn insert_tool_call(&self, rec: &ToolCallRecord) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO tool_calls (call_id, task_id, tool_name, arguments_json, summary, status, output, preview_diff, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                rec.call_id,
                rec.task_id,
                rec.tool_name,
                rec.arguments_json,
                rec.summary,
                rec.status,
                rec.output,
                rec.preview_diff,
                rec.created_at
            ],
        )?;
        Ok(())
    }

    pub fn update_tool_call_status(
        &self,
        call_id: &str,
        status: &str,
        output: Option<&str>,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE tool_calls SET status = ?1, output = ?2 WHERE call_id = ?3",
            params![status, output, call_id],
        )?;
        Ok(())
    }

    pub fn list_tool_calls(&self, task_id: &str) -> Result<Vec<ToolCallRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT call_id, task_id, tool_name, arguments_json, summary, status, output, preview_diff, created_at
             FROM tool_calls WHERE task_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![task_id], |r| {
            Ok(ToolCallRecord {
                call_id: r.get(0)?,
                task_id: r.get(1)?,
                tool_name: r.get(2)?,
                arguments_json: r.get(3)?,
                summary: r.get(4)?,
                status: r.get(5)?,
                output: r.get(6)?,
                preview_diff: r.get(7)?,
                created_at: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

fn role_to_str(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::System => "system",
        MessageRole::Tool => "tool",
    }
}

fn str_to_role(s: &str) -> MessageRole {
    match s {
        "user" => MessageRole::User,
        "assistant" => MessageRole::Assistant,
        "system" => MessageRole::System,
        "tool" => MessageRole::Tool,
        _ => MessageRole::System,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_crud_round_trip() {
        let store = Storage::open_in_memory().expect("in-memory db");
        let repo = RepoSummary {
            id: "r1".into(),
            name: "demo".into(),
            root_path: PathBuf::from("/tmp/demo"),
            backend: ExecutionBackend::Host,
        };
        store.upsert_repo(&repo).expect("insert repo");
        assert_eq!(store.list_repos().unwrap().len(), 1);

        let podman = ExecutionBackend::podman_default();
        store.update_repo_backend("r1", &podman).unwrap();
        assert_eq!(store.get_repo("r1").unwrap().unwrap().backend, podman);

        let task = TaskSummary {
            id: "t1".into(),
            repo_id: "r1".into(),
            title: "Fix bug".into(),
            branch_name: "harness/fix-bug".into(),
            worktree_path: PathBuf::from("/tmp/wt/fix-bug"),
            created_at: "2026-12-26T00:00:00Z".into(),
        };
        store.insert_task(&task).unwrap();
        assert_eq!(store.list_tasks().unwrap().len(), 1);

        let msg = ChatMessage {
            id: "m1".into(),
            task_id: "t1".into(),
            role: MessageRole::User,
            content: "hello".into(),
            reasoning_content: None,
            created_at: "2026-12-26T00:00:01Z".into(),
        };
        store.upsert_message(&msg).unwrap();
        assert_eq!(store.list_messages("t1").unwrap()[0].content, "hello");

        store.rename_task("t1", "Renamed Task").unwrap();
        assert_eq!(store.get_task("t1").unwrap().unwrap().title, "Renamed Task");

        store.clear_thread("t1").unwrap();
        assert!(store.list_messages("t1").unwrap().is_empty());
        assert!(store.list_tool_calls("t1").unwrap().is_empty());
        assert!(store.get_task("t1").unwrap().is_some());
    }
}
