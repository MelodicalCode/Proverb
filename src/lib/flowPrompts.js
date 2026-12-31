export function updatePendingPrompts(prompts, payload) {
    if (!payload) return prompts;
    const key = payload.id || payload.node_id;
    if (!key) return prompts;
    if (payload.resolved) return prompts.filter(prompt => (prompt.id || prompt.node_id) !== key);
    const index = prompts.findIndex(prompt => (prompt.id || prompt.node_id) === key);
    return index < 0 ? [...prompts, payload] : prompts.map((prompt, i) => i === index ? { ...prompt, ...payload } : prompt);
}

export function removePendingPrompt(prompts, request) {
    const key = request.id || request.node_id;
    return prompts.filter(prompt => (prompt.id || prompt.node_id) !== key);
}
