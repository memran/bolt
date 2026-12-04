use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use mime_guess::MimeGuess;
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub struct AppFilesystem {
    root: PathBuf,
}

impl AppFilesystem {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn resolve(&self, rel: &str) -> Result<PathBuf> {
        resolve_relative_path(&self.root, rel)
    }

    pub fn ensure_dir(&self, rel: &str) -> Result<PathBuf> {
        let resolved = self.resolve(rel)?;
        fs::create_dir_all(&resolved)
            .with_context(|| format!("create directory {}", resolved.display()))?;
        Ok(resolved)
    }

    pub fn open_append(&self, rel: &str) -> Result<File> {
        let resolved = self.resolve(rel)?;
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        Ok(OpenOptions::new()
            .create(true)
            .append(true)
            .write(true)
            .open(&resolved)
            .with_context(|| format!("open {}", resolved.display()))?)
    }

    pub fn put(&self, rel: &str, bytes: &[u8]) -> Result<String> {
        let resolved = self.resolve(rel)?;
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        fs::write(&resolved, bytes).with_context(|| format!("write {}", resolved.display()))?;
        Ok(rel.to_string())
    }

    pub fn get(&self, rel: &str) -> Result<Vec<u8>> {
        let resolved = self.resolve(rel)?;
        fs::read(&resolved).with_context(|| format!("read {}", resolved.display()))
    }

    pub fn exists(&self, rel: &str) -> Result<bool> {
        Ok(self.resolve(rel)?.exists())
    }

    pub fn delete(&self, rel: &str) -> Result<bool> {
        let resolved = self.resolve(rel)?;
        if resolved == self.root {
            return Err(anyhow::anyhow!(
                "operation would affect the filesystem root"
            ));
        }
        if resolved.is_file() {
            fs::remove_file(&resolved).with_context(|| format!("remove {}", resolved.display()))?;
            return Ok(true);
        }
        if resolved.is_dir() {
            fs::remove_dir_all(&resolved)
                .with_context(|| format!("remove {}", resolved.display()))?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn copy(&self, src: &str, dst: &str) -> Result<String> {
        let resolved_src = self.resolve(src)?;
        let resolved_dst = self.resolve(dst)?;
        if resolved_src == self.root || resolved_dst == self.root {
            return Err(anyhow::anyhow!(
                "operation would affect the filesystem root"
            ));
        }
        if !resolved_src.exists() {
            return Err(anyhow::anyhow!("source not found"));
        }
        if resolved_src == resolved_dst {
            return Ok(dst.to_string());
        }
        if resolved_src.is_dir() && resolved_dst.starts_with(&resolved_src) {
            return Err(anyhow::anyhow!(
                "destination cannot be inside source directory"
            ));
        }
        if let Some(parent) = resolved_dst.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        if resolved_src.is_dir() {
            copy_dir_recursive(&resolved_src, &resolved_dst)?;
        } else {
            fs::copy(&resolved_src, &resolved_dst)?;
        }
        Ok(dst.to_string())
    }

    pub fn move_path(&self, src: &str, dst: &str) -> Result<String> {
        let resolved_src = self.resolve(src)?;
        let resolved_dst = self.resolve(dst)?;
        if resolved_src == self.root || resolved_dst == self.root {
            return Err(anyhow::anyhow!(
                "operation would affect the filesystem root"
            ));
        }
        if !resolved_src.exists() {
            return Err(anyhow::anyhow!("source not found"));
        }
        if resolved_src == resolved_dst {
            return Ok(dst.to_string());
        }
        if resolved_src.is_dir() && resolved_dst.starts_with(&resolved_src) {
            return Err(anyhow::anyhow!(
                "destination cannot be inside source directory"
            ));
        }
        if let Some(parent) = resolved_dst.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        if resolved_src.is_dir() {
            copy_dir_recursive(&resolved_src, &resolved_dst)?;
            fs::remove_dir_all(&resolved_src)?;
        } else {
            fs::copy(&resolved_src, &resolved_dst)?;
            fs::remove_file(&resolved_src)?;
        }
        Ok(dst.to_string())
    }

    pub fn size(&self, rel: &str) -> Result<u64> {
        let resolved = self.resolve(rel)?;
        let meta = fs::metadata(&resolved)?;
        if meta.is_file() {
            Ok(meta.len())
        } else {
            Err(anyhow::anyhow!("path is not a file"))
        }
    }

    pub fn mime_type(&self, rel: &str) -> Result<String> {
        let resolved = self.resolve(rel)?;
        Ok(MimeGuess::from_path(&resolved)
            .first_or_octet_stream()
            .essence_str()
            .to_string())
    }

    pub fn last_modified(&self, rel: &str) -> Result<String> {
        let resolved = self.resolve(rel)?;
        let meta = fs::metadata(&resolved)?;
        let modified = meta.modified()?;
        let datetime: DateTime<Utc> = modified.into();
        Ok(datetime.to_rfc3339())
    }
}

pub fn resolve_relative_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        return Err(anyhow::anyhow!("storage path cannot be empty"));
    }
    let rel_path = Path::new(rel);

    if rel_path.is_absolute()
        || rel_path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir
                    | Component::Prefix(_)
                    | Component::RootDir
                    | Component::CurDir
            )
        })
    {
        return Err(anyhow::anyhow!(
            "storage path must be relative to the storage root"
        ));
    }

    Ok(root.join(rel_path))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{resolve_relative_path, AppFilesystem};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn relative_paths_reject_roots_traversal_and_dot() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "bolt-filesystem-paths-{stamp}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create root");

        assert!(resolve_relative_path(&root, "").is_err());
        assert!(resolve_relative_path(&root, ".").is_err());
        assert!(resolve_relative_path(&root, "../escape").is_err());
        assert_eq!(
            resolve_relative_path(&root, "uploads/file.txt").expect("valid path"),
            root.join("uploads/file.txt")
        );

        let filesystem = AppFilesystem::new(&root);
        assert!(filesystem.delete("").is_err());

        let _ = std::fs::remove_dir_all(root);
    }
}
