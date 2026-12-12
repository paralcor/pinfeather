import { useState } from "react";
import { parameters, validText, type Collection, type Library, type Template } from "./lib/library";

export type Edit =
  | { kind: "集合"; target?: Collection }
  | { kind: "材料"; collection: Collection; index?: number }
  | { kind: "模板"; target?: Template };

export function replaceCollection(library: Library, collection: Collection): Library {
  return { ...library, collections: library.collections.map(c => c.id === collection.id ? collection : c) };
}

export function LibraryEditor({ edit, library, cancel, save }: {
  edit: Edit; library: Library; cancel(): void;
  save(next: Library, selection?: { collection?: string; template?: string }): void;
}) {
  const item = edit.kind === "材料";
  const template = edit.kind === "模板";
  const existing = item ? edit.index !== undefined : !!edit.target;
  const [name, setName] = useState(item ? "" : edit.target?.name ?? "");
  const [body, setBody] = useState(item && edit.index !== undefined ? edit.collection.items[edit.index].text
    : template ? edit.target?.body ?? "# {{主题}}\n\n{{材料}}" : "");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const invalidName = !item && (!name.trim() || Array.from(name.trim()).length > 80);
  const invalidBody = template ? !parameters(body) : item && !validText(body, 256);

  function apply(remove: boolean) {
    if (remove ? !confirmDelete || !existing : invalidName || invalidBody) return;
    if (edit.kind === "材料") {
      const items = [...edit.collection.items];
      if (edit.index === undefined) items.push({ id: crypto.randomUUID(), text: body });
      else if (remove) items.splice(edit.index, 1);
      else items[edit.index] = { ...items[edit.index], text: body };
      save(replaceCollection(library, { ...edit.collection, items }));
    } else if (edit.kind === "集合") {
      const collection = { id: edit.target?.id ?? crypto.randomUUID(), name: name.trim(), items: edit.target?.items ?? [] };
      const collections = remove ? library.collections.filter(c => c.id !== collection.id)
        : edit.target ? replaceCollection(library, collection).collections : [...library.collections, collection];
      save({ ...library, collections }, { collection: remove ? collections[0]?.id ?? "" : collection.id });
    } else {
      const entry = { id: edit.target?.id ?? crypto.randomUUID(), name: name.trim(), body };
      const templates = remove ? library.templates.filter(t => t.id !== entry.id)
        : edit.target ? library.templates.map(t => t.id === entry.id ? entry : t) : [...library.templates, entry];
      save({ ...library, templates }, { template: remove ? "" : entry.id });
    }
  }

  return <div className="library-editor">
    <h3>{existing ? "编辑" : "新建"}{edit.kind}</h3>
    {!item && <>
      <label>{edit.kind}名称
        <input autoFocus value={name} autoComplete="off" onChange={e => setName(e.target.value)} />
      </label>
      <p className="library-hint">必填，最多 80 个字符。</p>
    </>}
    {(item || template) && <>
      <label>{edit.kind}正文
        <textarea autoFocus={item} rows={8} value={body} autoComplete="off" spellCheck={false}
          onChange={e => setBody(e.target.value)} />
      </label>
      <p className="library-hint">{template
        ? "必填。用 {{材料}} 插入集合，其他参数如 {{主题}} 在预览前填写。最多 32 KiB。"
        : "可粘贴文本、链接或代码，每条最多 256 KiB。"}</p>
    </>}
    {invalidName && name && <p className="error" role="alert">请输入 1 至 80 个字符的名称。</p>}
    {invalidBody && body && <p className="error" role="alert">{template
      ? "请检查模板大小、材料占位符和双花括号。参数名限 1 至 40 个中英文字符、数字或下划线，最多 64 个参数。"
      : "材料不能为空白或超过 256 KiB。"}</p>}
    {confirmDelete ? <div className="library-warning" role="group" aria-label="删除确认">
      <p>{item ? "将永久删除这条材料副本，保留原始历史。" : template
        ? "将永久删除所选模板。" : "将永久删除当前集合及其中所有材料副本，保留原始历史。"}</p>
      <div className="library-actions">
        <button onClick={() => setConfirmDelete(false)}>取消删除</button>
        <button className="library-danger" onClick={() => apply(true)}>确认删除{edit.kind}</button>
      </div>
    </div> : <div className="library-actions">
      {existing && <button className="library-danger" onClick={() => setConfirmDelete(true)}>删除{edit.kind}</button>}
      <button onClick={cancel}>取消编辑</button>
      <button className="library-primary" disabled={invalidName || invalidBody} onClick={() => apply(false)}>保存{edit.kind}</button>
    </div>}
  </div>;
}
