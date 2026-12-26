import { forwardRef, useEffect, useImperativeHandle, useRef } from "react";
import { Compartment, EditorState, RangeSetBuilder, StateEffect, StateField } from "@codemirror/state";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  ViewPlugin,
  type ViewUpdate,
  drawSelection,
  dropCursor,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  keymap,
  lineNumbers,
  placeholder as cmPlaceholder,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { bracketMatching } from "@codemirror/language";
import { scanSensitiveLocal } from "../lib/bridge";

// Disallow cross-line matches so multi-line JSX/JSON braces are never mis-highlighted.
const VAR_REGEX = /\{\{[^}\n]+\}\}/g;
const INCLUDE_REGEX = /@include\(([a-zA-Z0-9_\-/]+)\)/g;
const INLINE_CODE_REGEX = /`[^`\n]+`/g;
const BOLD_REGEX = /\*\*[^*\n]+\*\*/g;
const HEADING_REGEX = /^#{1,6}\s.+$/;
const FENCE_REGEX = /^```.*$/;
const LIST_MARKER_REGEX = /^(\s*(?:[-*+]|\d+\.)\s)/;

const varChipMark = Decoration.mark({ class: "cm-inkant-var" });
const includeChipMark = Decoration.mark({ class: "cm-inkant-include" });
const danglingIncludeMark = Decoration.mark({ class: "cm-inkant-include-dangling" });
const sensitiveMark = Decoration.mark({ class: "cm-inkant-sensitive" });
const headingMark = Decoration.mark({ class: "cm-inkant-heading" });
const fenceMark = Decoration.mark({ class: "cm-inkant-fence" });
const inlineCodeMark = Decoration.mark({ class: "cm-inkant-inline-code" });
const boldMark = Decoration.mark({ class: "cm-inkant-bold" });
const listMarkerMark = Decoration.mark({ class: "cm-inkant-list-marker" });

const setDanglingIncludesEffect = StateEffect.define<Set<string>>();

const danglingIncludesField = StateField.define<Set<string>>({
  create: () => new Set<string>(),
  update(value, tr) {
    for (const eff of tr.effects) {
      if (eff.is(setDanglingIncludesEffect)) {
        return eff.value;
      }
    }
    return value;
  },
});

function buildDecorations(view: EditorView): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  const highPriority: Array<{ from: number; to: number; priority: number; deco: Decoration }> = [];
  const markdownDecos: Array<{ from: number; to: number; priority: number; deco: Decoration }> = [];
  const dangling = view.state.field(danglingIncludesField, false) ?? new Set<string>();

  for (const { from, to } of view.visibleRanges) {
    const text = view.state.doc.sliceString(from, to);

    // 1. Sensitive data wavy underline (highest priority)
    const sensitiveHits = scanSensitiveLocal(text);
    for (const hit of sensitiveHits) {
      const s = hit.utf16_start ?? hit.byte_start;
      const e = hit.utf16_end ?? hit.byte_end;
      if (e > s) {
        highPriority.push({ from: from + s, to: from + e, priority: 1, deco: sensitiveMark });
      }
    }

    // 2. Variable chips {{ ... }} (works everywhere including ```{{ language }} fences & headings)
    VAR_REGEX.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = VAR_REGEX.exec(text)) !== null) {
      highPriority.push({
        from: from + m.index,
        to: from + m.index + m[0].length,
        priority: 2,
        deco: varChipMark,
      });
    }

    // 3. @include(slug) chips (with wavy error underline for dangling slugs)
    INCLUDE_REGEX.lastIndex = 0;
    while ((m = INCLUDE_REGEX.exec(text)) !== null) {
      const slug = m[1];
      highPriority.push({
        from: from + m.index,
        to: from + m.index + m[0].length,
        priority: 2,
        deco: dangling.has(slug) ? danglingIncludeMark : includeChipMark,
      });
    }

    // 4. Lightweight Markdown structural hierarchy (never swallows high-priority pills)
    let linePos = from;
    const lines = text.split("\n");
    for (let idx = 0; idx < lines.length; idx++) {
      const lineText = lines[idx];
      const lineEnd = linePos + lineText.length;

      if (FENCE_REGEX.test(lineText.trimStart())) {
        if (lineEnd > linePos) {
          markdownDecos.push({ from: linePos, to: lineEnd, priority: 3, deco: fenceMark });
        }
      } else if (HEADING_REGEX.test(lineText)) {
        if (lineEnd > linePos) {
          markdownDecos.push({ from: linePos, to: lineEnd, priority: 4, deco: headingMark });
        }
      } else {
        const listMatch = LIST_MARKER_REGEX.exec(lineText);
        if (listMatch) {
          markdownDecos.push({
            from: linePos,
            to: linePos + listMatch[1].length,
            priority: 4,
            deco: listMarkerMark,
          });
        }
        INLINE_CODE_REGEX.lastIndex = 0;
        let cm: RegExpExecArray | null;
        while ((cm = INLINE_CODE_REGEX.exec(lineText)) !== null) {
          markdownDecos.push({
            from: linePos + cm.index,
            to: linePos + cm.index + cm[0].length,
            priority: 4,
            deco: inlineCodeMark,
          });
        }
        BOLD_REGEX.lastIndex = 0;
        let bm: RegExpExecArray | null;
        while ((bm = BOLD_REGEX.exec(lineText)) !== null) {
          markdownDecos.push({
            from: linePos + bm.index,
            to: linePos + bm.index + bm[0].length,
            priority: 5,
            deco: boldMark,
          });
        }
      }
      linePos = lineEnd + 1;
    }
  }

  // Resolve non-overlapping high-priority spans first
  highPriority.sort((a, b) => a.from - b.from || a.priority - b.priority || b.to - a.to);
  const resolvedHigh: Array<{ from: number; to: number; deco: Decoration }> = [];
  let highLastTo = -1;
  for (const item of highPriority) {
    if (item.from < highLastTo || item.to <= item.from) continue;
    resolvedHigh.push({ from: item.from, to: item.to, deco: item.deco });
    highLastTo = item.to;
  }

  // Subtract high-priority ranges from Markdown structural spans so pills inside ```{{ lang }} render cleanly
  const finalSpans: Array<{ from: number; to: number; priority: number; deco: Decoration }> =
    resolvedHigh.map((s) => ({ ...s, priority: 1 }));

  for (const md of markdownDecos) {
    let cursor = md.from;
    for (const blk of resolvedHigh) {
      if (blk.to <= cursor) continue;
      if (blk.from >= md.to) break;
      if (blk.from > cursor) {
        finalSpans.push({ from: cursor, to: blk.from, priority: md.priority, deco: md.deco });
      }
      cursor = Math.max(cursor, blk.to);
      if (cursor >= md.to) break;
    }
    if (cursor < md.to) {
      finalSpans.push({ from: cursor, to: md.to, priority: md.priority, deco: md.deco });
    }
  }

  finalSpans.sort((a, b) => a.from - b.from || a.priority - b.priority || b.to - a.to);
  let lastTo = -1;
  for (const item of finalSpans) {
    if (item.from < lastTo || item.to <= item.from) continue;
    builder.add(item.from, item.to, item.deco);
    lastTo = item.to;
  }
  return builder.finish();
}

const geekHighlightPlugin = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = buildDecorations(view);
    }
    update(update: ViewUpdate) {
      const danglingChanged = update.transactions.some((tr) =>
        tr.effects.some((e) => e.is(setDanglingIncludesEffect)),
      );
      if (update.docChanged || update.viewportChanged || danglingChanged) {
        this.decorations = buildDecorations(update.view);
      }
    }
  },
  {
    decorations: (v) => v.decorations,
  },
);

function createInkantEditorTheme(dark: boolean) {
  return EditorView.theme(
    {
      "&": {
        fontSize: "13px",
        lineHeight: "1.68",
        backgroundColor: "transparent",
        color: "var(--ink-fg)",
        height: "100%",
      },
      ".cm-scroller": {
        fontFamily: "var(--font-mono)",
        overflow: "auto",
      },
      ".cm-content": {
        padding: "12px 16px 24px 12px",
        caretColor: "var(--ink-accent)",
      },
      "&.cm-focused": {
        outline: "none",
      },
      ".cm-line": {
        padding: "1px 0",
      },
      ".cm-gutters": {
        backgroundColor: "var(--ink-surface-1)",
        color: "var(--ink-fg-faint)",
        borderRight: "1px solid var(--ink-border-subtle)",
        fontSize: "11px",
        fontVariantNumeric: "tabular-nums",
        userSelect: "none",
      },
      ".cm-lineNumbers .cm-gutterElement": {
        minWidth: "38px",
        padding: "0 10px 0 8px",
        textAlign: "right",
      },
      ".cm-activeLine": {
        backgroundColor: "var(--ink-cm-active-line)",
      },
      ".cm-activeLineGutter": {
        backgroundColor: "var(--ink-cm-active-line)",
        color: "var(--ink-accent-fg)",
        fontWeight: "600",
      },
      ".cm-cursor, .cm-dropCursor": {
        borderLeft: "2px solid var(--ink-accent)",
      },
      "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": {
        backgroundColor: "var(--ink-cm-selection) !important",
      },
      ".cm-matchingBracket, &.cm-focused .cm-matchingBracket": {
        backgroundColor: "var(--ink-cm-bracket)",
        borderRadius: "2px",
        outline: "1px solid var(--ink-accent-border)",
      },
      ".cm-placeholder": {
        color: "var(--ink-fg-faint)",
      },
    },
    { dark },
  );
}

export interface CursorPosition {
  line: number;
  col: number;
}

export interface PromptCodeEditorHandle {
  insertAtCursor: (snippet: string) => void;
  focus: () => void;
}

interface PromptCodeEditorProps {
  value: string;
  onChange: (next: string) => void;
  dark: boolean;
  placeholder?: string;
  danglingIncludes?: string[];
  onCursorChange?: (pos: CursorPosition) => void;
}

export const PromptCodeEditor = forwardRef<PromptCodeEditorHandle, PromptCodeEditorProps>(
  function PromptCodeEditor(
    {
      value,
      onChange,
      dark,
      placeholder = "输入提示词内容，使用 {{ topic }} 插入变量胶囊，或 @include(slug) 复用规范...",
      danglingIncludes = [],
      onCursorChange,
    },
    ref,
  ) {
    const hostRef = useRef<HTMLDivElement | null>(null);
    const viewRef = useRef<EditorView | null>(null);
    const themeCompRef = useRef(new Compartment());
    const placeholderCompRef = useRef(new Compartment());
    const isSyncingRef = useRef(false);
    const initialValueRef = useRef(value);
    const initialDarkRef = useRef(dark);
    const initialPlaceholderRef = useRef(placeholder);
    const onChangeRef = useRef(onChange);
    onChangeRef.current = onChange;
    const onCursorChangeRef = useRef(onCursorChange);
    onCursorChangeRef.current = onCursorChange;

    useImperativeHandle(
      ref,
      () => ({
        insertAtCursor(snippet: string) {
          const view = viewRef.current;
          if (!view) return;
          const { from, to } = view.state.selection.main;
          view.dispatch({
            changes: { from, to, insert: snippet },
            selection: { anchor: from + snippet.length },
            scrollIntoView: true,
          });
          view.focus();
        },
        focus() {
          viewRef.current?.focus();
        },
      }),
      [],
    );

    useEffect(() => {
      const host = hostRef.current;
      if (!host) return;

      const emitCursor = (state: EditorState) => {
        if (!onCursorChangeRef.current) return;
        const head = state.selection.main.head;
        const line = state.doc.lineAt(head);
        onCursorChangeRef.current({
          line: line.number,
          col: head - line.from + 1,
        });
      };

      const state = EditorState.create({
        doc: initialValueRef.current,
        extensions: [
          danglingIncludesField,
          lineNumbers(),
          highlightActiveLineGutter(),
          highlightSpecialChars(),
          history(),
          drawSelection(),
          dropCursor(),
          bracketMatching(),
          highlightActiveLine(),
          keymap.of([...defaultKeymap, ...historyKeymap]),
          EditorView.lineWrapping,
          themeCompRef.current.of(createInkantEditorTheme(initialDarkRef.current)),
          geekHighlightPlugin,
          placeholderCompRef.current.of(cmPlaceholder(initialPlaceholderRef.current)),
          EditorView.updateListener.of((update) => {
            if (update.docChanged && !isSyncingRef.current) {
              onChangeRef.current(update.state.doc.toString());
            }
            if (update.selectionSet || update.docChanged) {
              emitCursor(update.state);
            }
          }),
        ],
      });

      const view = new EditorView({ state, parent: host });
      viewRef.current = view;
      emitCursor(view.state);

      return () => {
        view.destroy();
        viewRef.current = null;
      };
    }, []);

    useEffect(() => {
      const view = viewRef.current;
      if (!view) return;
      view.dispatch({
        effects: themeCompRef.current.reconfigure(createInkantEditorTheme(dark)),
      });
    }, [dark]);

    useEffect(() => {
      const view = viewRef.current;
      if (!view) return;
      view.dispatch({
        effects: placeholderCompRef.current.reconfigure(cmPlaceholder(placeholder)),
      });
    }, [placeholder]);

    useEffect(() => {
      const view = viewRef.current;
      if (!view) return;
      view.dispatch({
        effects: setDanglingIncludesEffect.of(new Set(danglingIncludes)),
      });
    }, [danglingIncludes]);

    useEffect(() => {
      const view = viewRef.current;
      if (!view) return;
      const current = view.state.doc.toString();
      if (current !== value) {
        isSyncingRef.current = true;
        try {
          // Keep external programmatic replacements (polish / rollback / quick-fix) undoable (#41 Med#3)
          view.dispatch({
            changes: { from: 0, to: current.length, insert: value },
          });
        } finally {
          isSyncingRef.current = false;
        }
      }
    }, [value]);

    return (
      <div
        ref={hostRef}
        data-testid="codemirror-editor"
        className="h-full w-full overflow-hidden"
        style={{ backgroundColor: "var(--ink-surface-2)" }}
      />
    );
  },
);
