use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitStatus {
    pub repo_path: String,
    pub branch: String,
    pub staged: Vec<String>,
    pub modified: Vec<String>,
    pub untracked: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommitInfo {
    pub hash: String,
    pub message: String,
    pub author: String,
    pub timestamp: String,
}

#[tauri::command]
pub async fn git_status(repo_path: String) -> Result<GitStatus, String> {
    // TODO: Use git2 crate
    Ok(GitStatus {
        repo_path,
        branch: String::new(),
        staged: vec![],
        modified: vec![],
        untracked: vec![],
    })
}

#[tauri::command]
pub async fn git_diff(repo_path: String, file: Option<String>) -> Result<String, String> {
    // TODO: Use git2 crate
    Ok(String::new())
}

#[tauri::command]
pub async fn git_stage(repo_path: String, files: Vec<String>) -> Result<(), String> {
    // TODO: Use git2 crate
    Ok(())
}

#[tauri::command]
pub async fn git_commit(repo_path: String, message: String) -> Result<String, String> {
    // TODO: Use git2 crate
    Ok(String::new())
}

#[tauri::command]
pub async fn git_log(repo_path: String, limit: usize) -> Result<Vec<GitCommitInfo>, String> {
    // TODO: Use git2 crate
    Ok(vec![])
}
