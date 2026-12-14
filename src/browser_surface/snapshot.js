(named => {
    if (location.protocol !== 'http:' && location.protocol !== 'https:') return null;
    const body = document.body;
    const width = innerWidth;
    const height = innerHeight;
    const output = {text: '', targets: [], truncated: false};
    if (!body) return named ? null : output;
    let match = null;

    const visibleBox = rect => rect.width > 0 && rect.height > 0 &&
        rect.right > 0 && rect.left < width && rect.bottom > 0 && rect.top < height;
    const visible = element => element.checkVisibility({
        opacityProperty: true,
        visibilityProperty: true,
        contentVisibilityAuto: true,
    });
    const selector = element => {
        const parts = [];
        for (let node = element; node && parts.length < 10; node = node.parentElement) {
            if (node === document.documentElement) {
                parts.unshift('html');
                return parts.join(' > ').slice(0, 240);
            }
            if (node.id && node.id.length <= 64) {
                const id = '#' + CSS.escape(node.id);
                const matches = document.querySelectorAll(id);
                if (matches.length === 1 && matches[0] === node) {
                    parts.unshift(id);
                    const path = parts.join(' > ');
                    return path.length <= 240 ? path : null;
                }
            }
            let nth = 1;
            for (let sibling = node.previousElementSibling; sibling; sibling = sibling.previousElementSibling) {
                if (++nth > 256) return null;
            }
            parts.unshift(`:nth-child(${nth})`);
        }
        return null;
    };

    const controls = 'a[href],button,input:not([type=hidden]),select,textarea,summary,label,[role]:is([role=button],[role=link],[role=menuitem],[role=checkbox],[role=radio],[role=switch],[role=tab],[role=option],[role=combobox],[role=textbox],[role=searchbox],[role=slider]),[tabindex],[contenteditable]';
    const roleOf = node => {
        const role = node.getAttribute('role');
        if (role) return role.slice(0, 32);
        switch (node.localName) {
            case 'a': return 'link';
            case 'summary': return 'button';
            case 'select': return node.multiple || node.size > 1 ? 'listbox' : 'combobox';
            case 'textarea': return 'textbox';
            case 'input':
                switch (node.type) {
                    case 'checkbox': case 'radio': return node.type;
                    case 'button': case 'submit': case 'reset': case 'image': return 'button';
                    case 'range': return 'slider';
                    case 'number': return 'spinbutton';
                    case 'search': return 'searchbox';
                    default: return 'textbox';
                }
            default: return node.isContentEditable ? 'textbox' : node.localName.slice(0, 32);
        }
    };
    const labelText = root => {
        if (!root) return '';
        const nodes = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
        let text = '';
        for (let i = 0, child; i < 48 && text.length < 120 && (child = nodes.nextNode()); ++i) {
            if (child.nodeType === Node.TEXT_NODE && !child.parentElement.closest('script,style,textarea,[aria-hidden=true]')) {
                text += child.substringData(0, 120);
            } else if (child.localName === 'img') {
                text += child.alt.slice(0, 120);
            }
        }
        return text.trim();
    };
    const nameOf = node => {
        const ids = node.getAttribute('aria-labelledby')?.slice(0, 512).trim();
        const referenced = ids && ids.split(/\s+/, 4).map(id => labelText(document.getElementById(id))).join(' ').trim();
        const name = referenced || node.getAttribute('aria-label') || labelText(node.labels?.[0]) ||
            node.getAttribute('alt') || (node.matches('input:is([type=submit],[type=reset],[type=button])') && node.value) ||
            (!node.matches('input,textarea,select,[contenteditable]') && labelText(node)) ||
            node.getAttribute('placeholder') || node.getAttribute('title') || '';
        return name.slice(0, 120).replace(/\s+/g, ' ').trim();
    };
    // Limit the text preview, not the search for visible controls or duplicate names.
    const mask = named ? NodeFilter.SHOW_ELEMENT : NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT;
    const walker = document.createTreeWalker(body, mask, {
        acceptNode(node) {
            return node.nodeType === Node.ELEMENT_NODE && node.matches('script,style,noscript,template')
                ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
        },
    });
    const range = named ? null : document.createRange();
    let remaining = 4500;
    let textBudget = 2400;
    for (let node; (node = walker.nextNode());) {
        if (node.nodeType === Node.TEXT_NODE) {
            if (remaining <= 1 || textBudget <= 0) {
                output.truncated = true;
                if (output.targets.length >= 40) break;
                continue;
            }
            --textBudget;
            const count = Math.min(node.length, 256, remaining - 1);
            if (count < 1 || !visible(node.parentElement)) continue;
            const text = node.substringData(0, count).trim();
            if (!text) continue;
            range.setStart(node, 0);
            range.setEnd(node, count);
            if (!visibleBox(range.getBoundingClientRect())) continue;
            if (count < node.length) output.truncated = true;
            output.text += text + '\n';
            remaining -= text.length + 1;
        } else if (node.matches(controls)) {
            if (!named && output.targets.length >= 40) {
                output.truncated = true;
                if (remaining <= 1 || textBudget <= 0) break;
                continue;
            }
            const role = roleOf(node);
            if (named && named.role !== role) continue;
            const r = node.getBoundingClientRect();
            if (!visibleBox(r) || !visible(node)) continue;
            const x = Math.round((Math.max(0, r.left) + Math.min(width - 1, r.right)) / 2);
            const y = Math.round((Math.max(0, r.top) + Math.min(height - 1, r.bottom)) / 2);
            const hit = document.elementFromPoint(x, y);
            if (!node.contains(hit)) continue;
            const name = nameOf(node);
            if (named) {
                if (name !== named.name) continue;
                if (match) return {error: 'ambiguous'};
                match = node;
                continue;
            }
            const target = {tag: node.localName.slice(0, 32), role, name, selector: selector(node), x, y};
            if (node === document.activeElement) target.focused = true;
            if (node.matches(':disabled') || node.closest('[aria-disabled=true]')) target.disabled = true;
            if (node.matches('input[type=checkbox],input[type=radio]')) target.checked = node.indeterminate ? 'mixed' : node.checked;
            for (const state of ['checked', 'expanded', 'pressed', 'selected', 'required', 'readonly']) {
                const value = node.getAttribute(`aria-${state}`);
                if (value === 'true' || value === 'false') target[state] = value === 'true';
                if (value === 'mixed') target[state] = value;
            }
            if (node.localName === 'select') {
                target.selected = node.selectedOptions[0]?.label.slice(0, 80);
                target.options = [];
                for (let i = 0; i < Math.min(12, node.options.length); i++) {
                    target.options.push(node.options[i].label.slice(0, 80));
                }
                if (node.options.length > 12) output.truncated = true;
            }
            if (node.required) target.required = true;
            if (node.readOnly) target.readonly = true;
            output.targets.push(target);
        }
    }
    if (named) return match;
    if (remaining <= 1) output.truncated = true;
    return output;
})
