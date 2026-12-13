import { useEffect, useRef, useState } from "react";
import { parseErrorCode } from "./lib/ipc";
import { readableError } from "./lib/desktop";
import type { ManagementControl, ManagementRequest } from "./lib/history-management";
const protectedFavorite = "已收藏条目受保护，请先取消收藏后再删除。";

export function HistoryManagement({ control, ready, items, favorites, historyRevision, selectedId, selectedFavorited, onChanged, onUnconfirmed }: {
  control: ManagementControl; ready: boolean; items: number; favorites: number; historyRevision: string;
  selectedId: string | null; selectedFavorited: boolean;
  onChanged(request: Exclude<ManagementRequest, { action: "backup" }>): void;
  onUnconfirmed?(request: Exclude<ManagementRequest, { action: "backup" }>): void;
}) {
  const [confirmation, setConfirmation] = useState<ManagementRequest | null>(null);
  const [busy, setBusy] = useState(false), [message, setMessage] = useState("");
  const [failed, setFailed] = useState(false);
  const pending = useRef(false);
  const disabled = !ready || busy;
  const unprotected = items - favorites;
  useEffect(() => { setConfirmation(null); }, [ready, items, selectedId, selectedFavorited, historyRevision]);
  if (!control.available) return null;
  const validConfirmation = confirmation && (confirmation.action === "delete"
    ? !selectedFavorited && confirmation.clip_id === selectedId && confirmation.expected_items === items
    : confirmation.action === "clear" && unprotected > 0 && confirmation.expected_items === items &&
      confirmation.expected_history_revision === historyRevision);
  async function run(request: ManagementRequest) {
    if (disabled || pending.current) return;
    pending.current = true; setBusy(true); setMessage(""); setFailed(false); setConfirmation(null);
    try {
      const result = await control.run(request);
      setMessage(request.action === "backup" ? `历史备份已保存：${result.backup_path}` : `已删除 ${result.deleted} 条历史，保留 ${result.favorites} 条已收藏历史。`);
      if (request.action !== "backup") onChanged(request);
    } catch (error) {
      setFailed(true);
      if (request.action === "delete" && typeof error === "object" && error !== null &&
          "code" in error && error.code === "invalid_input" && "retryable" in error && error.retryable === false &&
          "message" in error && error.message === "clip is favorited; unfavorite before deleting") {
        setMessage(protectedFavorite);
      } else {
        const code = parseErrorCode(typeof error === "object" && error !== null && "code" in error ? error.code : null);
        const unknown = !code.ok || code.value === "timeout" || code.value === "cleanup_failed" || code.value === "protocol_error";
        // A timeout or a failed usage read can arrive after the deletion committed.
        if (request.action !== "backup" && (unknown || code.value === "storage_unavailable")) onUnconfirmed?.(request);
        const unconfirmed = request.action === "backup" ? "操作未确认完成。请刷新核对历史及备份目录。请勿使用 .pending 暂存文件恢复。"
          : "操作未确认完成。请核对刷新后的历史，再决定后续操作。";
        setMessage(unknown || (request.action === "backup" && code.value === "storage_unavailable") ? unconfirmed
          : code.value === "busy" ? "历史状态已变化或操作繁忙，请刷新后重新确认。" : readableError(error));
      }
    }
    finally { pending.current = false; setBusy(false); }
  }
  return <section className="status-card" aria-label="历史管理" aria-busy={busy}>
    <h2>历史管理</h2>
    <p className="notice">历史最多 10,000 条，载荷合计 256 MiB。默认不自动删除，启用保留规则后会清理未收藏的历史。管理前请暂停收录，等待队列清空。</p>
    <div className="toolbar">
      <button disabled={disabled || !selectedId || selectedFavorited} onClick={() => setConfirmation({ action: "delete", clip_id: selectedId!, expected_items: items })}>删除选中条目</button>
      <button disabled={disabled || unprotected === 0} onClick={() => setConfirmation({ action: "clear", expected_items: items, expected_history_revision: historyRevision })}>清空未收藏历史</button>
      <button disabled={disabled} onClick={() => void run({ action: "backup" })}>备份历史</button>
    </div>
    {selectedFavorited && (!failed || message !== protectedFavorite) && <p className="notice">{protectedFavorite}</p>}
    {validConfirmation && <div role="group" aria-label="删除确认">
      <p>{confirmation.action === "delete" ? `将永久删除条目 ${confirmation.clip_id}，不影响其他历史。` : `将永久删除 ${unprotected} 条未收藏历史，保留 ${favorites} 条已收藏历史。该操作不受搜索词限制。`}集合中的副本、导出文件和已有备份不受影响。</p>
      <button disabled={disabled} onClick={() => void run(confirmation)}>确认删除</button>
      <button disabled={busy} onClick={() => setConfirmation(null)}>取消</button>
    </div>}
    {message && <p role={failed ? "alert" : "status"}>{message}</p>}
    <p className="notice">备份包含已保存的历史、收藏、标签、格式数据、集合和模板，不含排除设置及未保存队列。备份存入数据目录的 backups 文件夹。恢复只写入新目录，自动清理和连续复制收藏均会关闭。</p>
  </section>;
}
