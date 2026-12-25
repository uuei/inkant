import { forwardRef, useEffect, useImperativeHandle, useRef } from "react";
import { Compartment, EditorState, RangeSetBuilder, Transaction } from "@codemirror/state";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  ViewPlugin,
  type ViewUpdate,
  keymap,
  placeholder as cmPlaceholder,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { markdown } from "@codemirror/lang-markdown";

// Disallow cross-line matches so multi-line JSX/JSON braces are never mis-highlighted.
const VAR_REGEX = /\{\{[^}\n]+\}\}/g;
const INCLUDE_REGEX = /@include\([a-zA-Z0-9_\-/]+\)/g;

const varChipMark = Decoration.mark({ class: "cm-inkant-var" });
const includeChipMark = Decoration.mark({ class: "cm-inkant-include" });

function buildChipDecorations(view: EditorView): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  const matches: Array<{ from: number; to: number; deco: Decoration }> = [];

  for (const { from, to } of view.visibleRanges) {
    const text = view.state.doc.sliceString(from, to);
    VAR_REGEX.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = VAR_REGEX.exec(text)) !== null) {
      matches.push({ from: from + m.index, to: from + m.index + m[0].length, deco: varChipMark });
    }
    INCLUDE_REGEX.lastIndex = 0;
    while ((m = INCLUDE_REGEX.exec(text)) !== null) {
      matches.push({
        from: from + m.index,
        to: from + m.index + m[0].length,
        deco: includeChipMark,
      });
    }
  }

  matches.sort((a, b) => a.from - b.from || a.to - b.to);
  let lastTo = -1;
  for (const item of matches) {
    if (item.from < lastTo) continue;
    builder.add(item.from, item.to, item.deco);
    lastTo = item.to;
  }
  return builder.finish();
}

const chipHighlightPlugin = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = buildChipDecorations(view);
    }
    update(update: ViewUpdate) {
      if (update.docChanged || update.viewportChanged) {
        this.decorations = buildChipDecorations(update.view);
      }
    }
  },
  {
    decorations: (v) => v.decorations,
  },
);

const inkantEditorTheme = EditorView.theme({
  "&": {
    fontSize: "13.5px",
    lineHeight: "1.65",
    backgroundColor: "transparent",
    color: "var(--ink-fg)",
    height: "100%",
  },
  ".cm-scroller": {
    fontFamily:
      '"JetBrains Mono", "Cascadia Code", "Fira Code", "Microsoft YaHei UI", "PingFang SC", "Noto Sans CJK SC", monospace',
    overflow: "auto",
  },
  ".cm-content": {
    padding: "14px 16px",
    caretColor: "var(--ink-accent)",
  },
  "&.cm-focused": {
    outline: "none",
  },
  ".cm-line": {
    padding: "1px 0",
  },
  ".cm-activeLine": {
    backgroundColor: "rgba(245, 158, 11, 0.05)",
  },
});

export interface PromptCodeEditorHandle {
  insertAtCursor: (snippet: string) => void;
  focus: () => void;
}

interface PromptCodeEditorProps {
  value: string;
  onChange: (next: string) => void;
  placeholder?: string;
}

export const PromptCodeEditor = forwardRef<PromptCodeEditorHandle, PromptCodeEditorProps>(
  function PromptCodeEditor(
    {
      value,
      onChange,
      placeholder = "输入提示词内容，使用 {{ topic }} 插入彩色填空胶囊，或 @include(slug) 复用规范...",
    },
    ref,
  ) {
    const hostRef = useRef<HTMLDivElement | null>(null);
    const viewRef = useRef<EditorView | null>(null);
    const placeholderCompRef = useRef(new Compartment());
    const isSyncingRef = useRef(false);
    const initialValueRef = useRef(value);
    const initialPlaceholderRef = useRef(placeholder);
    const onChangeRef = useRef(onChange);
    onChangeRef.current = onChange;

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

      const state = EditorState.create({
        doc: initialValueRef.current,
        extensions: [
          history(),
          keymap.of([...defaultKeymap, ...historyKeymap]),
          markdown(),
          EditorView.lineWrapping,
          inkantEditorTheme,
          chipHighlightPlugin,
          placeholderCompRef.current.of(cmPlaceholder(initialPlaceholderRef.current)),
          EditorView.updateListener.of((update) => {
            if (update.docChanged && !isSyncingRef.current) {
              onChangeRef.current(update.state.doc.toString());
            }
          }),
        ],
      });

      const view = new EditorView({ state, parent: host });
      viewRef.current = view;

      return () => {
        view.destroy();
        viewRef.current = null;
      };
    }, []);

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
      const current = view.state.doc.toString();
      if (current !== value) {
        isSyncingRef.current = true;
        try {
          view.dispatch({
            changes: { from: 0, to: current.length, insert: value },
            annotations: Transaction.addToHistory.of(false),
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
        className="h-full w-full overflow-hidden rounded-xl border transition-colors focus-within:border-amber-500/50"
        style={{
          borderColor: "var(--ink-border)",
          backgroundColor: "var(--ink-editor-bg)",
        }}
      />
    );
  },
);
