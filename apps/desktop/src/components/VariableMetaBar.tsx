import { useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  Plus,
  SlidersHorizontal,
  Star,
  Trash2,
  X,
} from "lucide-react";
import type { AssetKind, VariableSpec } from "../types";

export const VALID_VAR_NAME_RE = /^[\p{L}_][\p{L}\p{N}_]*$/u;

export function isValidVarName(name: string): boolean {
  return VALID_VAR_NAME_RE.test(name.trim());
}

interface VariableMetaBarProps {
  kind: AssetKind;
  onChangeKind: (kind: AssetKind) => void;
  pinned: boolean;
  onTogglePin: () => void;
  description: string;
  onChangeDescription: (desc: string) => void;
  tags: string;
  onChangeTags: (tags: string) => void;
  variables: VariableSpec[];
  onChangeVariables: (next: VariableSpec[]) => void;
  undeclaredVars: string[];
  unusedVars: string[];
  onInsertVarInBody: (varName: string) => void;
}

const KIND_OPTIONS: Array<{ value: AssetKind; label: string }> = [
  { value: "prompt", label: "Prompt" },
  { value: "persona", label: "Persona" },
  { value: "skill", label: "Skill" },
  { value: "rule", label: "Rule" },
];

const SOURCE_OPTIONS = [
  { value: "", label: "手动填写" },
  { value: "clipboard", label: "自动: 剪贴板" },
  { value: "git.diff", label: "自动: git.diff" },
  { value: "url.readable", label: "自动: 网页正文" },
];

export function VariableMetaBar({
  kind,
  onChangeKind,
  pinned,
  onTogglePin,
  description,
  onChangeDescription,
  tags,
  onChangeTags,
  variables,
  onChangeVariables,
  undeclaredVars,
  unusedVars,
  onInsertVarInBody,
}: VariableMetaBarProps) {
  const [expanded, setExpanded] = useState(false);

  // Stable per-row client keys so renaming v.name NEVER unmounts inputs or drops focus (#54 P1-1)
  const nextRowIdRef = useRef(1);
  const rowKeysRef = useRef<string[]>([]);
  while (rowKeysRef.current.length < variables.length) {
    rowKeysRef.current.push(`row-${nextRowIdRef.current++}`);
  }
  if (rowKeysRef.current.length > variables.length) {
    rowKeysRef.current = rowKeysRef.current.slice(0, variables.length);
  }

  const [optionDrafts, setOptionDrafts] = useState<Record<string, string>>({});

  const unusedSet = useMemo(() => new Set(unusedVars), [unusedVars]);

  const nameCounts = useMemo(() => {
    const map = new Map<string, number>();
    for (const v of variables) {
      const n = v.name.trim();
      if (n) map.set(n, (map.get(n) ?? 0) + 1);
    }
    return map;
  }, [variables]);

  const hasInvalidOrDupVars = useMemo(
    () =>
      variables.some((v) => {
        const n = v.name.trim();
        return !isValidVarName(n) || (nameCounts.get(n) ?? 0) > 1;
      }),
    [nameCounts, variables],
  );

  const updateVarAt = (idx: number, patch: Partial<VariableSpec>) => {
    const next = variables.map((v, i) => (i === idx ? { ...v, ...patch } : v));
    onChangeVariables(next);
  };

  const removeVarAt = (idx: number) => {
    const removedKey = rowKeysRef.current[idx];
    rowKeysRef.current = rowKeysRef.current.filter((_, i) => i !== idx);
    if (removedKey) {
      setOptionDrafts((prev) => {
        const copy = { ...prev };
        delete copy[removedKey];
        return copy;
      });
    }
    onChangeVariables(variables.filter((_, i) => i !== idx));
  };

  const moveVar = (idx: number, dir: -1 | 1) => {
    const target = idx + dir;
    if (target < 0 || target >= variables.length) return;
    const keysNext = [...rowKeysRef.current];
    const [movedKey] = keysNext.splice(idx, 1);
    keysNext.splice(target, 0, movedKey);
    rowKeysRef.current = keysNext;

    const next = [...variables];
    const [item] = next.splice(idx, 1);
    next.splice(target, 0, item);
    onChangeVariables(next);
  };

  const addNewVariable = (name = "") => {
    let base = name.trim() || "topic";
    if (!name.trim()) {
      let n = 1;
      while (variables.some((v) => v.name === base)) {
        n += 1;
        base = `var_${n}`;
      }
    } else if (variables.some((v) => v.name === base)) {
      return;
    }
    rowKeysRef.current = [...rowKeysRef.current, `row-${nextRowIdRef.current++}`];
    onChangeVariables([
      ...variables,
      {
        name: base,
        label: base,
        type: "text",
        options: [],
        default: "",
        source: null,
        remember: true,
      },
    ]);
    setExpanded(true);
  };

  const addOptionToVar = (idx: number, rowKey: string) => {
    const raw = (optionDrafts[rowKey] ?? "").trim();
    if (!raw) return;
    const current = variables[idx];
    if (!current) return;
    if (!current.options.includes(raw)) {
      updateVarAt(idx, { options: [...current.options, raw] });
    }
    setOptionDrafts((prev) => ({ ...prev, [rowKey]: "" }));
  };

  return (
    <div
      data-testid="variable-meta-bar"
      className="shrink-0 border-b"
      style={{
        borderColor: "var(--ink-border)",
        backgroundColor: "var(--ink-surface-1)",
      }}
    >
      {/* Compact 1-line metadata strip (zero wrapping even at 960x640) */}
      <div className="flex flex-nowrap items-center gap-1.5 px-3.5 py-1.5 text-[11px]">
        {/* Kind selector */}
        <div className="relative shrink-0">
          <select
            data-testid="meta-kind-select"
            aria-label="卡片类型"
            value={kind}
            onChange={(e) => onChangeKind(e.target.value as AssetKind)}
            className="ink-select py-0.5 pl-1.5 pr-5 font-mono text-[10px] uppercase"
          >
            {KIND_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
          <ChevronDown
            className="pointer-events-none absolute right-1 top-1/2 h-3 w-3 -translate-y-1/2"
            style={{ color: "var(--ink-fg-muted)" }}
          />
        </div>

        {/* Pin toggle */}
        <button
          type="button"
          data-testid="meta-pin-btn"
          onClick={onTogglePin}
          className="ink-btn shrink-0 px-1.5 py-0.5 text-[11px]"
          style={
            pinned
              ? {
                  borderColor: "var(--ink-accent-border)",
                  backgroundColor: "var(--ink-accent-soft)",
                  color: "var(--ink-accent-fg)",
                }
              : undefined
          }
          title={pinned ? "取消置顶" : "置顶到顶部"}
        >
          <Star className={`h-3 w-3 ${pinned ? "fill-current" : ""}`} />
          <span className="hidden xl:inline">{pinned ? "已置顶" : "置顶"}</span>
        </button>

        {/* Inline description */}
        <input
          data-testid="meta-description-input"
          value={description}
          onChange={(e) => onChangeDescription(e.target.value)}
          placeholder="一句话描述用途..."
          className="min-w-[60px] flex-1 bg-transparent px-1 py-0.5 text-[11px] outline-none placeholder:text-[var(--ink-fg-faint)]"
          style={{ color: "var(--ink-fg-secondary)" }}
        />

        {/* Inline tags */}
        <div
          className="flex shrink-0 items-center gap-1 rounded-[4px] border px-1.5 py-0.5"
          style={{
            borderColor: "var(--ink-border-subtle)",
            backgroundColor: "var(--ink-surface-0)",
          }}
        >
          <span className="font-mono text-[10px]" style={{ color: "var(--ink-fg-faint)" }}>
            #
          </span>
          <input
            data-testid="meta-tags-input"
            value={tags}
            onChange={(e) => onChangeTags(e.target.value)}
            placeholder="标签1, 标签2"
            className="w-20 bg-transparent text-[11px] outline-none placeholder:text-[var(--ink-fg-faint)] xl:w-28"
            style={{ color: "var(--ink-fg-secondary)" }}
          />
        </div>

        {/* Expand variable studio toggle */}
        <button
          type="button"
          data-testid="toggle-variables-panel-btn"
          onClick={() => setExpanded((e) => !e)}
          className="ink-btn shrink-0 px-2 py-0.5 text-[11px] font-medium"
          style={
            hasInvalidOrDupVars
              ? {
                  borderColor: "var(--ink-danger)",
                  backgroundColor: "var(--ink-danger-soft)",
                  color: "var(--ink-danger-fg)",
                }
              : expanded || undeclaredVars.length > 0
                ? {
                    borderColor: "var(--ink-accent-border)",
                    backgroundColor: expanded ? "var(--ink-accent-soft)" : undefined,
                    color: "var(--ink-accent-fg)",
                  }
                : undefined
          }
        >
          <SlidersHorizontal className="h-3 w-3" />
          <span className="ink-num">变量 ({variables.length})</span>
          {hasInvalidOrDupVars && <AlertTriangle className="h-3 w-3" />}
          {!hasInvalidOrDupVars && undeclaredVars.length > 0 && (
            <span
              className="ink-num rounded-[3px] px-1 text-[9.5px] font-bold"
              style={{
                backgroundColor: "var(--ink-accent)",
                color: "var(--ink-accent-on)",
              }}
              title={`正文检测到 ${undeclaredVars.length} 个未声明变量`}
            >
              +{undeclaredVars.length}
            </span>
          )}
          {expanded ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
        </button>
      </div>

      {/* Expandable Visual Variable Designer */}
      {expanded && (
        <div
          data-testid="variables-designer-panel"
          className="max-h-[240px] space-y-2.5 overflow-y-auto border-t px-4 py-2.5 text-xs"
          style={{
            borderColor: "var(--ink-border-subtle)",
            backgroundColor: "var(--ink-surface-0)",
          }}
        >
          {undeclaredVars.length > 0 && (
            <div
              className="flex flex-wrap items-center justify-between gap-2 rounded-[6px] border px-2.5 py-1.5 text-[11px]"
              style={{
                borderColor: "var(--ink-accent-border)",
                backgroundColor: "var(--ink-accent-soft)",
                color: "var(--ink-accent-fg)",
              }}
            >
              <span>正文发现未声明变量，一键收录为可视化胶囊：</span>
              <div className="flex flex-wrap gap-1.5">
                {undeclaredVars.map((uv) => (
                  <button
                    key={uv}
                    type="button"
                    data-testid={`adopt-undeclared-var-${uv}`}
                    onClick={() => addNewVariable(uv)}
                    className="ink-btn-primary px-2 py-0.5 font-mono text-[10.5px]"
                  >
                    <Plus className="h-2.5 w-2.5" />
                    收录 {uv}
                  </button>
                ))}
              </div>
            </div>
          )}

          {variables.length === 0 ? (
            <div
              className="flex items-center justify-between py-1 text-[11.5px]"
              style={{ color: "var(--ink-fg-muted)" }}
            >
              <span>暂未声明变量胶囊（在正文写入 {"{{ topic }}"} 或手动新建）</span>
              <button
                type="button"
                data-testid="add-variable-btn"
                onClick={() => addNewVariable()}
                className="ink-btn px-2 py-1 text-[11px]"
              >
                <Plus className="h-3 w-3" />
                新增变量
              </button>
            </div>
          ) : (
            <div className="space-y-2">
              {variables.map((v, idx) => {
                const rowKey = rowKeysRef.current[idx] ?? `row-fallback-${idx}`;
                const trimmedName = v.name.trim();
                const invalidName = !isValidVarName(trimmedName);
                const duplicateName = !invalidName && (nameCounts.get(trimmedName) ?? 0) > 1;
                const isUnused = !invalidName && unusedSet.has(trimmedName);

                return (
                  <div
                    key={rowKey}
                    data-testid={`var-editor-row-${v.name || idx}`}
                    className="ink-panel space-y-2 rounded-[6px] p-2.5"
                    style={{
                      backgroundColor: "var(--ink-surface-2)",
                      borderColor:
                        invalidName || duplicateName ? "var(--ink-danger)" : "var(--ink-border)",
                    }}
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <input
                        aria-label="变量名"
                        data-testid={`var-name-input-${idx}`}
                        value={v.name}
                        onChange={(e) =>
                          updateVarAt(idx, {
                            name: e.target.value.replace(/\s+/g, "_"),
                          })
                        }
                        placeholder="变量名"
                        className="ink-input w-24 px-2 py-1 font-mono text-[11px]"
                        style={
                          invalidName || duplicateName
                            ? {
                                borderColor: "var(--ink-danger)",
                                color: "var(--ink-danger-fg)",
                              }
                            : undefined
                        }
                      />
                      <input
                        aria-label="显示标签"
                        value={v.label ?? ""}
                        onChange={(e) => updateVarAt(idx, { label: e.target.value })}
                        placeholder="显示标签"
                        className="ink-input w-24 px-2 py-1 text-[11px]"
                      />
                      <div className="relative">
                        <select
                          aria-label="控件类型"
                          value={v.type}
                          onChange={(e) => updateVarAt(idx, { type: e.target.value })}
                          className="ink-select py-1 pl-2 pr-6 text-[11px]"
                        >
                          <option value="text">单行 text</option>
                          <option value="textarea">多行 textarea</option>
                          <option value="select">选项 select</option>
                        </select>
                        <ChevronDown
                          className="pointer-events-none absolute right-1.5 top-1/2 h-3 w-3 -translate-y-1/2"
                          style={{ color: "var(--ink-fg-muted)" }}
                        />
                      </div>
                      <div className="relative">
                        <select
                          aria-label="自动注入源"
                          value={v.source ?? ""}
                          onChange={(e) =>
                            updateVarAt(idx, { source: e.target.value || null })
                          }
                          className="ink-select py-1 pl-2 pr-6 text-[11px]"
                        >
                          {SOURCE_OPTIONS.map((s) => (
                            <option key={s.value} value={s.value}>
                              {s.label}
                            </option>
                          ))}
                        </select>
                        <ChevronDown
                          className="pointer-events-none absolute right-1.5 top-1/2 h-3 w-3 -translate-y-1/2"
                          style={{ color: "var(--ink-fg-muted)" }}
                        />
                      </div>
                      <input
                        aria-label="默认值"
                        value={v.default ?? ""}
                        onChange={(e) => updateVarAt(idx, { default: e.target.value || null })}
                        placeholder="默认值..."
                        className="ink-input min-w-[90px] flex-1 px-2 py-1 text-[11px]"
                      />

                      <label
                        className="flex cursor-pointer items-center gap-1.5 text-[10.5px]"
                        style={{ color: "var(--ink-fg-muted)" }}
                      >
                        <span>记住上次</span>
                        <button
                          type="button"
                          role="switch"
                          aria-checked={v.remember !== false}
                          data-checked={v.remember !== false ? "true" : "false"}
                          onClick={() => updateVarAt(idx, { remember: v.remember === false })}
                          className="ink-switch"
                        >
                          <span className="ink-switch-thumb" />
                        </button>
                      </label>

                      <div className="flex items-center gap-0.5">
                        <button
                          type="button"
                          disabled={idx === 0}
                          onClick={() => moveVar(idx, -1)}
                          className="ink-btn p-1"
                          title="上移"
                        >
                          <ArrowUp className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          disabled={idx === variables.length - 1}
                          onClick={() => moveVar(idx, 1)}
                          className="ink-btn p-1"
                          title="下移"
                        >
                          <ArrowDown className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          onClick={() => removeVarAt(idx)}
                          className="ink-btn p-1 hover:text-[var(--ink-danger-fg)]"
                          title="删除变量"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>

                    {(invalidName || duplicateName) && (
                      <div
                        data-testid={`var-name-error-${idx}`}
                        className="flex items-center gap-1.5 text-[10.5px]"
                        style={{ color: "var(--ink-danger-fg)" }}
                      >
                        <AlertTriangle className="h-3 w-3 shrink-0" />
                        <span>
                          {invalidName
                            ? "变量名必须是合法标识符（字母/汉字/下划线开头，不含连字符或符号）"
                            : `变量名「${trimmedName}」与其它胶囊重复，请修改为唯一名称`}
                        </span>
                      </div>
                    )}

                    {isUnused && (
                      <div
                        className="flex items-center justify-between text-[10.5px]"
                        style={{ color: "var(--ink-accent-fg)" }}
                      >
                        <span>正文中尚未使用 {`{{ ${trimmedName} }}`}</span>
                        <button
                          type="button"
                          onClick={() => onInsertVarInBody(trimmedName)}
                          className="underline hover:opacity-80"
                        >
                          插入到光标处
                        </button>
                      </div>
                    )}

                    {v.type === "select" && (
                      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                        <span className="text-[10.5px]" style={{ color: "var(--ink-fg-muted)" }}>
                          选项胶囊：
                        </span>
                        {v.options.map((opt, optIdx) => (
                          <span
                            key={`${opt}-${optIdx}`}
                            className="inline-flex items-center gap-1 rounded-[4px] border px-1.5 py-0.5 text-[10.5px]"
                            style={{
                              borderColor: "var(--ink-border)",
                              backgroundColor: "var(--ink-surface-1)",
                              color: "var(--ink-fg-secondary)",
                            }}
                          >
                            {opt}
                            <button
                              type="button"
                              onClick={() =>
                                updateVarAt(idx, {
                                  options: v.options.filter((_, k) => k !== optIdx),
                                })
                              }
                              className="opacity-60 hover:opacity-100"
                              aria-label={`移除选项 ${opt}`}
                            >
                              <X className="h-2.5 w-2.5" />
                            </button>
                          </span>
                        ))}
                        <div className="flex items-center gap-1">
                          <input
                            value={optionDrafts[rowKey] ?? ""}
                            onChange={(e) =>
                              setOptionDrafts((prev) => ({ ...prev, [rowKey]: e.target.value }))
                            }
                            onKeyDown={(e) => {
                              const native = e.nativeEvent as globalThis.KeyboardEvent & {
                                keyCode?: number;
                              };
                              if (
                                e.key === "Enter" &&
                                !native.isComposing &&
                                native.keyCode !== 229
                              ) {
                                e.preventDefault();
                                addOptionToVar(idx, rowKey);
                              }
                            }}
                            placeholder="新选项 + 回车"
                            className="ink-input w-28 px-1.5 py-0.5 text-[10.5px]"
                          />
                          <button
                            type="button"
                            onClick={() => addOptionToVar(idx, rowKey)}
                            className="ink-btn px-1.5 py-0.5 text-[10.5px]"
                          >
                            <Plus className="h-2.5 w-2.5" />
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                );
              })}
              <div className="flex justify-end">
                <button
                  type="button"
                  data-testid="add-variable-btn"
                  onClick={() => addNewVariable()}
                  className="ink-btn px-2.5 py-1 text-[11px]"
                >
                  <Plus className="h-3 w-3" />
                  新增变量胶囊
                </button>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
