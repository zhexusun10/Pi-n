//! Small, independently readable references for an author. Never inject the
//! contents into a wake, or copy credentials, session text or provider settings.
use super::*;

pub(super) fn write(
    root: &Path,
    directory: &Path,
    chinese: bool,
    draft: &Value,
) -> Result<PathBuf, String> {
    let dir = directory.join("reference");
    crate::path_safety::real_child_path(root, &dir, false)?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let pages = if chinese {
        [
            (
                "events.md",
                include_str!("../../../resources/ambient-hook/zh/events.md"),
                "sourceLogPath",
                "打开草稿时选中的对话日志（只读，非固定事件来源）：",
            ),
            (
                "inputs.md",
                include_str!("../../../resources/ambient-hook/zh/inputs.md"),
                "",
                "",
            ),
            (
                "targets.md",
                include_str!("../../../resources/ambient-hook/zh/targets.md"),
                "modelCatalogPath",
                "可用模型与思考等级（按模型 ID grep）：",
            ),
            (
                "history.md",
                include_str!("../../../resources/ambient-hook/zh/history.md"),
                "dataRoot",
                "以上路径相对于数据目录：",
            ),
        ]
    } else {
        [
            (
                "events.md",
                include_str!("../../../resources/ambient-hook/en/events.md"),
                "sourceLogPath",
                "Selected conversation log (read only; not a fixed event source): ",
            ),
            (
                "inputs.md",
                include_str!("../../../resources/ambient-hook/en/inputs.md"),
                "",
                "",
            ),
            (
                "targets.md",
                include_str!("../../../resources/ambient-hook/en/targets.md"),
                "modelCatalogPath",
                "Available models and thinking levels (grep by model ID): ",
            ),
            (
                "history.md",
                include_str!("../../../resources/ambient-hook/en/history.md"),
                "dataRoot",
                "Paths above are relative to the data directory: ",
            ),
        ]
    };
    for (name, text, key, label) in pages {
        let path = dir.join(name);
        crate::path_safety::real_child_path(root, &path, true)?;
        let mut page = text.to_owned();
        if let Some(value) = draft.get(key).and_then(Value::as_str) {
            page.push_str(&format!("\n{label}{value}\n"));
        }
        crate::path_safety::write_file_no_follow(&path, page.as_bytes())?;
    }
    Ok(crate::native::host_path(&dir))
}
