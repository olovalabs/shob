(mode, target, resolve, option) => {
    if (location.protocol !== 'http:' && location.protocol !== 'https:') return {error: 'unavailable'};
    let node;
    try {
        node = typeof target === 'string' ? document.querySelector(target) :
            target === null ? document.activeElement :
            Array.isArray(target) ? document.elementFromPoint(target[0], target[1]) : resolve(target);
        if (node && !(node instanceof Element)) return node;
    } catch {
        return {error: 'invalid-selector'};
    }

    const visiblePoint = element => {
        if (!element?.checkVisibility({opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true})) return null;
        const rect = element.getBoundingClientRect();
        const left = Math.max(0, rect.left);
        const top = Math.max(0, rect.top);
        const right = Math.min(innerWidth, rect.right);
        const bottom = Math.min(innerHeight, rect.bottom);
        if (left >= right || top >= bottom) return null;
        const x = Math.min(innerWidth - 1, Math.round((left + right) / 2));
        const y = Math.min(innerHeight - 1, Math.round((top + bottom) / 2));
        return element.contains(document.elementFromPoint(x, y)) ? [x, y] : null;
    };

    const point = visiblePoint(node);
    if (mode === 'focus-point') return point ?? [innerWidth / 2, innerHeight / 2];
    if (mode === 'hidden') return !node?.checkVisibility({opacityProperty: true, visibilityProperty: true}) ||
        !node.getClientRects().length;
    if (mode === 'visible') return point !== null;
    const disabled = node?.matches(':disabled') || node?.closest('[aria-disabled=true]');
    if (mode === 'enabled') return point !== null && !disabled;
    if (disabled && mode !== 'hover') return {error: 'disabled'};
    if (mode === 'point' || mode === 'hover') return point ?? {error: 'unavailable'};
    if (target !== null && !point) return {error: 'unavailable'};

    if (mode === 'choose') {
        if (!(node instanceof HTMLSelectElement) || node.multiple) return {error: 'not-select'};
        let selected = null;
        for (const item of node.options) {
            if (item.label !== option && item.value !== option) continue;
            if (selected) return {error: 'ambiguous-option'};
            selected = item;
        }
        if (!selected || selected.matches(':disabled')) return {error: 'no-option'};
        node.focus({preventScroll: true});
        if (node.selectedIndex !== selected.index) {
            node.selectedIndex = selected.index;
            node.dispatchEvent(new Event('input', {bubbles: true, composed: true}));
            node.dispatchEvent(new Event('change', {bubbles: true}));
        }
        return point;
    }

    const field = node?.closest('input, textarea, [contenteditable]');
    if (!field || field.matches(':disabled, [readonly]') ||
        (field.localName === 'input' && !['text', 'search', 'password', 'url', 'tel', 'email', 'number'].includes(field.type)) ||
        (!field.matches('input, textarea') && !field.isContentEditable)) {
        return {error: 'not-editable'};
    }
    if (target !== null) field.focus({preventScroll: true});
    if (field !== document.activeElement) return {error: 'not-editable'};
    if (mode === 'fill') {
        if (field.isContentEditable) {
            const range = document.createRange();
            range.selectNodeContents(field);
            const selection = getSelection();
            selection.removeAllRanges();
            selection.addRange(range);
        } else {
            field.select();
        }
        if (field !== document.activeElement) return {error: 'not-editable'};
    }
    return point ?? visiblePoint(field) ?? [innerWidth / 2, innerHeight / 2];
}
