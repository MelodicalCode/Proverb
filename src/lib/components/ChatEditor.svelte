<script>
    import { onMount, onDestroy } from 'svelte';
    import { Editor } from '@tiptap/core';
    import StarterKit from '@tiptap/starter-kit';
    import { Table, TableRow, TableCell, TableHeader } from '@tiptap/extension-table';
    import Placeholder from '@tiptap/extension-placeholder';
    import CodeBlockLowlight from '@tiptap/extension-code-block-lowlight';
    import { Plugin, PluginKey } from '@tiptap/pm/state';
    import { createLowlight, common } from 'lowlight';
    import hljs from 'highlight.js/lib/common';
    import csharp from 'highlight.js/lib/languages/csharp';
    import python from 'highlight.js/lib/languages/python';
    import javascript from 'highlight.js/lib/languages/javascript';
    import typescript from 'highlight.js/lib/languages/typescript';
    import rust from 'highlight.js/lib/languages/rust';
    import cpp from 'highlight.js/lib/languages/cpp';
    import json from 'highlight.js/lib/languages/json';
    import bash from 'highlight.js/lib/languages/bash';
    import sql from 'highlight.js/lib/languages/sql';
    import html from 'highlight.js/lib/languages/xml';
    import css from 'highlight.js/lib/languages/css';
    import markdown from 'highlight.js/lib/languages/markdown';
    import yaml from 'highlight.js/lib/languages/yaml';

    const lowlight = createLowlight(common);
    lowlight.register('csharp', csharp);
    lowlight.register('python', python);
    lowlight.register('javascript', javascript);
    lowlight.register('typescript', typescript);
    lowlight.register('rust', rust);
    lowlight.register('cpp', cpp);
    lowlight.register('json', json);
    lowlight.register('bash', bash);
    lowlight.register('sql', sql);
    lowlight.register('html', html);
    lowlight.register('css', css);
    lowlight.register('markdown', markdown);
    lowlight.register('yaml', yaml);

    // Auto-detect language for code blocks without an explicit language
    const autoDetectPlugin = new Plugin({
        key: new PluginKey('autoDetectLang'),
        view: (editorView) => ({
            update: () => {
                editorView.dom.querySelectorAll('pre code').forEach((block) => {
                    const pre = block.closest('pre');
                    if (!pre) return;
                    // Only auto-detect if no language class is set
                    if (block.className) return;
                    const text = block.textContent;
                    if (!text || text.trim().length < 10) return;
                    try {
                        const result = hljs.highlightAuto(text);
                        if (result.language && result.value !== hljs.highlight(text, { language: result.language }).value) {
                            // Language detected with confidence — apply it
                            block.innerHTML = result.value;
                            block.classList.add('hljs-language-' + result.language);
                            // Show detected language label
                            let label = pre.querySelector('.lang-label');
                            if (!label) {
                                label = document.createElement('span');
                                label.className = 'lang-label';
                                pre.appendChild(label);
                            }
                            label.textContent = result.language;
                        }
                    } catch {
                        // ignore detection failures
                    }
                });
            },
        }),
    });

    let { onSend, disabled = false, onReady, onUpdate } = $props();

    let editorEl = $state(null);
    let editor = $state(null);

    onMount(() => {
        editor = new Editor({
            element: editorEl,
            extensions: [
                StarterKit.configure({
                    heading: { levels: [1, 2, 3] },
                    codeBlock: false,
                }),
                CodeBlockLowlight.configure({ lowlight }),
                autoDetectPlugin,
                Table.configure({ resizable: true }),
                TableRow,
                TableCell,
                TableHeader,
                Placeholder.configure({
                    placeholder: 'Type a message... (Shift+Enter to send)',
                }),
            ],
            editorProps: {
                attributes: {
                    class: 'tiptap-editor',
                },
                handleKeyDown: (view, event) => {
                    if (event.key === 'Enter' && event.shiftKey) {
                        event.preventDefault();
                        if (editor && !disabled) {
                            const html = editor.getHTML();
                            const text = editor.getText();
                            if (text.trim()) {
                                onSend(html);
                                editor.commands.clearContent();
                            }
                        }
                        return true;
                    }
                    return false;
                },
            },
        });

        // Notify parent on content changes
        editor.on('update', () => {
            if (onUpdate) onUpdate(editor.getText());
        });

        // Expose the editor instance to parent
        if (onReady) onReady(editor);

        return () => {
            if (editor) editor.destroy();
        };
    });
</script>

<div bind:this={editorEl} class="editor-wrapper"></div>

<style>
    .editor-wrapper {
        flex: 1;
        min-height: 36px;
        max-height: 300px;
        overflow-y: auto;
    }

    .editor-wrapper :global(.tiptap-editor) {
        min-height: 36px;
        max-height: 280px;
        overflow-y: auto;
        padding: 8px 12px;
        border-radius: 6px;
        border: 1px solid var(--btn-border);
        background: var(--bg);
        color: var(--text);
        font-family: inherit;
        font-size: 14px;
        line-height: 1.5;
        outline: none;
    }

    .editor-wrapper :global(.tiptap-editor:focus) {
        border-color: var(--accent);
    }

    .editor-wrapper :global(.tiptap-editor p) {
        margin: 4px 0;
    }

    .editor-wrapper :global(.tiptap-editor p.is-editor-empty:first-child::before) {
        content: attr(data-placeholder);
        color: var(--text-muted);
        pointer-events: none;
        height: 0;
        float: left;
    }

    .editor-wrapper :global(.tiptap-editor ul),
    .editor-wrapper :global(.tiptap-editor ol) {
        padding-left: 20px;
        margin: 4px 0;
    }

    .editor-wrapper :global(.tiptap-editor li) {
        margin: 2px 0;
    }

    .editor-wrapper :global(.tiptap-editor li p) {
        margin: 0;
    }

    .editor-wrapper :global(.tiptap-editor code) {
        background: var(--bg-tertiary);
        padding: 1px 4px;
        border-radius: 3px;
        font-size: 13px;
    }

    .editor-wrapper :global(.tiptap-editor pre) {
        background: var(--bg-tertiary);
        padding: 8px 12px;
        border-radius: 4px;
        overflow-x: auto;
        margin: 6px 0;
    }

    .editor-wrapper :global(.tiptap-editor pre code) {
        background: none;
        padding: 0;
        display: block;
        font-family: 'Cascadia Code', 'Fira Code', Consolas, monospace;
        white-space: pre;
    }

    .editor-wrapper :global(.tiptap-editor pre) {
        position: relative;
    }

    .editor-wrapper :global(.lang-label) {
        position: absolute;
        top: 4px;
        right: 8px;
        font-size: 10px;
        color: var(--text-muted);
        font-family: sans-serif;
        opacity: 0.7;
    }

    /* highlight.js token colors (dark theme) */
    .editor-wrapper :global(.hljs-keyword),
    .editor-wrapper :global(.hljs-selector-tag),
    .editor-wrapper :global(.hljs-meta) { color: #c678dd; }
    .editor-wrapper :global(.hljs-string),
    .editor-wrapper :global(.hljs-attribute) { color: #98c379; }
    .editor-wrapper :global(.hljs-number),
    .editor-wrapper :global(.hljs-literal) { color: #d19a66; }
    .editor-wrapper :global(.hljs-title),
    .editor-wrapper :global(.hljs-function .hljs-title) { color: #61afef; }
    .editor-wrapper :global(.hljs-built_in),
    .editor-wrapper :global(.hljs-type) { color: #e5c07b; }
    .editor-wrapper :global(.hljs-comment),
    .editor-wrapper :global(.hljs-quote) { color: #7f848e; font-style: italic; }
    .editor-wrapper :global(.hljs-variable),
    .editor-wrapper :global(.hljs-template-variable) { color: #e06c75; }
    .editor-wrapper :global(.hljs-regexp) { color: #56b6c2; }

    .editor-wrapper :global(.tiptap-editor h1),
    .editor-wrapper :global(.tiptap-editor h2),
    .editor-wrapper :global(.tiptap-editor h3) {
        margin: 8px 0 4px;
        font-weight: 600;
    }

    .editor-wrapper :global(.tiptap-editor blockquote) {
        border-left: 3px solid var(--accent);
        margin: 6px 0;
        padding-left: 10px;
        color: var(--text-muted);
    }

    .editor-wrapper :global(.tiptap-editor table) {
        border-collapse: collapse;
        width: 100%;
        margin: 8px 0;
        font-size: 13px;
    }

    .editor-wrapper :global(.tiptap-editor th),
    .editor-wrapper :global(.tiptap-editor td) {
        border: 1px solid var(--border);
        padding: 6px 8px;
        text-align: left;
        min-width: 80px;
        position: relative;
    }

    .editor-wrapper :global(.tiptap-editor th) {
        background: var(--bg-tertiary);
        font-weight: 600;
    }

    .editor-wrapper :global(.tiptap-editor .selectedCell) {
        background: color-mix(in srgb, var(--accent) 20%, transparent);
    }

    .editor-wrapper :global(.tiptap-editor hr) {
        border: none;
        border-top: 1px solid var(--border);
        margin: 8px 0;
    }

    .editor-wrapper :global(.tiptap-editor strong) {
        font-weight: 600;
    }

    .editor-wrapper :global(.tiptap-editor em) {
        font-style: italic;
    }

    .editor-wrapper :global(.tiptap-editor a) {
        color: var(--accent);
        text-decoration: underline;
    }
</style>
