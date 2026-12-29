// One realm's JavaScript API wrappers. The document, mutations and selectors
// live in the Rust host; this closure only retains wrappers and event listeners.
(function () {
    'use strict';
    const parse = JSON.parse.bind(JSON);
    const stringify = JSON.stringify.bind(JSON);
    const string = String;
    const keys = Object.keys.bind(Object);
    const seed = parse(globalThis.__genezSeed);
    const native = globalThis.__genezDOM;
    delete globalThis.__genezSeed;
    delete globalThis.__genezDOM;
    const identities = new WeakMap();
    const getIdentity = identities.get.bind(identities);
    const wrappers = new Map();
    const metadata = new WeakMap();
    const events = new WeakMap();
    const eventState = events.get.bind(events);
    const listeners = new WeakMap();
    const getListeners = listeners.get.bind(listeners);
    const token = {};
    const messages = [];
    const diagnostics = [];
    let listenerCount = 0;
    let readyState = 'loading';
    let document;
    function call(op, node, fields) {
        const data = fields || {};
        data.op = op;
        if (node !== undefined) data.id = id(node);
        return parse(native(stringify(data)));
    }
    function id(node) {
        const value = getIdentity(node);
        if (value === undefined) throw new TypeError('A node from this DOM realm is required.');
        return value;
    }
    function info(node) { return call('inspect', node); }
    function list(values) {
        values.item = function (index) { return this[index] || null; };
        return values;
    }
    function wrap(identifier) {
        if (identifier === null || identifier === undefined) return null;
        if (wrappers.has(identifier)) return wrappers.get(identifier);
        const description = parse(native(stringify({ op: 'inspect', id: identifier })));
        const value = description.kind === 9 ? new GenezDocument(token, identifier) : description.kind === 1 ? new GenezElement(token, identifier) : new GenezNode(token, identifier);
        metadata.set(value, description);
        wrappers.set(identifier, value);
        return value;
    }
    function create(kind, value, namespace) { return wrap(call('create', undefined, { kind, value: string(value || ''), namespace })); }
    function recordError(error) { if (diagnostics.length < 64) diagnostics.push(string(error).slice(0, 2048)); }
    function query(root, selector) { return list(call('query', root, { selector: string(selector) }).map(wrap)); }
    function listenerTable(target) {
        let table = getListeners(target);
        if (!table) { table = Object.create(null); listeners.set(target, table); }
        return table;
    }
    function addListener(target, type, callback, options) {
        if (typeof callback !== 'function' && (!callback || typeof callback.handleEvent !== 'function')) return;
        const name = string(type);
        const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
        const table = listenerTable(target);
        const entries = table[name] || (table[name] = []);
        if (entries.some(entry => entry.callback === callback && entry.capture === capture)) return;
        if (listenerCount >= 1000) throw new RangeError('Limit of 1,000 event listeners exceeded.');
        entries.push({ callback, capture, once: !!(options && options.once), passive: !!(options && options.passive) });
        listenerCount++;
    }
    function removeListener(target, type, callback, options) {
        const entries = listenerTable(target)[string(type)] || [];
        const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
        const index = entries.findIndex(entry => entry.callback === callback && entry.capture === capture);
        if (index >= 0) { entries.splice(index, 1); listenerCount--; }
    }
    function invoke(target, event, capture, phase) {
        const value = eventState(event);
        value.currentTarget = target; value.phase = phase;
        const entries = (listenerTable(target)[event.type] || []).slice();
        for (const entry of entries) {
            if (entry.capture !== capture || value.immediate) continue;
            if (entry.once) removeListener(target, event.type, entry.callback, entry.capture);
            value.passive = entry.passive;
            try {
                if (typeof entry.callback === 'function') entry.callback.call(target, event);
                else entry.callback.handleEvent(event);
            } catch (error) { recordError(error); }
            value.passive = false;
        }
        if (!capture && !value.immediate) {
            try { const handler = target['on' + event.type]; if (typeof handler === 'function' && handler.call(target, event) === false) event.preventDefault(); }
            catch (error) { recordError(error); }
        }
    }
    function dispatch(target, event) {
        const value = eventState(event);
        if (!value || value.dispatching) throw new TypeError('An undispatched Event is required.');
        const path = [target];
        if (getIdentity(target) !== undefined) {
            for (let parent = target.parentNode; parent; parent = parent.parentNode) path.push(parent);
            if (path[path.length - 1] === document) path.push(globalThis);
        }
        value.dispatching = true; value.target = target; value.path = path.slice();
        value.stopped = false; value.immediate = false;
        for (let index = path.length - 1; index > 0 && !value.stopped; index--) invoke(path[index], event, true, 1);
        if (!value.stopped) { invoke(target, event, true, 2); if (!value.immediate) invoke(target, event, false, 2); }
        if (event.bubbles) for (let index = 1; index < path.length && !value.stopped; index++) invoke(path[index], event, false, 3);
        value.dispatching = false; value.currentTarget = null; value.phase = 0;
        return !event.defaultPrevented;
    }
    class GenezEventTarget {
        addEventListener(type, callback, options) { addListener(this, type, callback, options); }
        removeEventListener(type, callback, options) { removeListener(this, type, callback, options); }
        dispatchEvent(event) { return dispatch(this, event); }
    }
    class GenezNode extends GenezEventTarget {
        constructor(secret, identifier) { super(); if (secret !== token) throw new TypeError('Illegal Node constructor'); identities.set(this, identifier); }
        get nodeType() { return metadata.get(this).kind; }
        get nodeName() { const value = metadata.get(this); return value.kind === 1 && value.namespace === 'http://www.w3.org/1999/xhtml' ? value.tag.toUpperCase() : value.tag; }
        get parentNode() { return wrap(info(this).parent); }
        get parentElement() { const parent = this.parentNode; return parent && parent.nodeType === 1 ? parent : null; }
        get ownerDocument() { return this === document ? null : document; }
        get childNodes() { return list(info(this).children.map(wrap)); }
        get children() { return list(this.childNodes.filter(child => child.nodeType === 1)); }
        get firstChild() { return this.childNodes[0] || null; }
        get lastChild() { const values = this.childNodes; return values[values.length - 1] || null; }
        get firstElementChild() { return this.children[0] || null; }
        get lastElementChild() { const values = this.children; return values[values.length - 1] || null; }
        get childElementCount() { return this.children.length; }
        get nextSibling() { const parent = this.parentNode; if (!parent) return null; const values = parent.childNodes; return values[values.indexOf(this) + 1] || null; }
        get previousSibling() { const parent = this.parentNode; if (!parent) return null; const values = parent.childNodes; return values[values.indexOf(this) - 1] || null; }
        get nextElementSibling() { let next = this.nextSibling; while (next && next.nodeType !== 1) next = next.nextSibling; return next; }
        get previousElementSibling() { let previous = this.previousSibling; while (previous && previous.nodeType !== 1) previous = previous.previousSibling; return previous; }
        get textContent() { return this.nodeType === 9 || this.nodeType === 10 ? null : call('text', this); }
        set textContent(value) { call('set_text', this, { value: value == null ? '' : string(value) }); }
        get nodeValue() { return this.nodeType === 3 || this.nodeType === 8 ? call('text', this) : null; }
        set nodeValue(value) { if (this.nodeType === 3 || this.nodeType === 8) this.textContent = value; }
        get isConnected() { let root = this; for (let count = 0; count < 257 && root.parentNode; count++) root = root.parentNode; return root === document; }
        getRootNode() { let root = this; for (let count = 0; count < 257 && root.parentNode; count++) root = root.parentNode; return root; }
        appendChild(child) { return this.insertBefore(child, null); }
        insertBefore(child, reference) { call('append', this, { child: id(child), before: reference == null ? null : id(reference) }); return child; }
        removeChild(child) { call('remove', this, { child: id(child) }); return child; }
        replaceChild(child, previous) { if (child === previous) return previous; this.insertBefore(child, previous); this.removeChild(previous); return previous; }
        remove() { const parent = this.parentNode; if (parent) parent.removeChild(this); }
        append(...children) { for (const child of children) this.appendChild(getIdentity(child) === undefined ? document.createTextNode(string(child)) : child); }
        prepend(...children) { const reference = this.firstChild; for (const child of children) this.insertBefore(getIdentity(child) === undefined ? document.createTextNode(string(child)) : child, reference); }
        replaceChildren(...children) { for (const child of this.childNodes) this.removeChild(child); this.append(...children); }
        hasChildNodes() { return this.childNodes.length > 0; }
        contains(candidate) { for (let node = candidate; node && getIdentity(node) !== undefined; node = node.parentNode) if (node === this) return true; return false; }
        querySelector(selector) { return query(this, selector)[0] || null; }
        querySelectorAll(selector) { return query(this, selector); }
        getElementsByTagName(tag) { return list(query(this, '*').filter(element => tag === '*' || element.localName === string(tag).toLowerCase())); }
        getElementsByClassName(name) { const classes = string(name).trim().split(/\s+/).filter(Boolean); return list(classes.length ? query(this, '*').filter(element => classes.every(value => element.classList.contains(value))) : []); }
        cloneNode(deep) {
            const current = info(this);
            let clone;
            if (current.kind === 1) {
                clone = document.createElementNS(current.namespace, current.tag);
                for (const name of keys(current.attrs)) clone.setAttribute(name, current.attrs[name]);
            } else if (current.kind === 3) clone = document.createTextNode(current.text);
            else if (current.kind === 8) clone = document.createComment(current.text);
            else if (current.kind === 11) clone = document.createDocumentFragment();
            else throw new TypeError('Cloning this node type is not supported.');
            if (deep) for (const child of this.childNodes) clone.appendChild(child.cloneNode(true));
            return clone;
        }
    }
    function camelToCss(name) { if (name === 'cssFloat') return 'float'; return string(name).replace(/[A-Z]/g, letter => '-' + letter.toLowerCase()); }
    function declarationEntries(source) {
        const entries = [];
        let start = 0, depth = 0, quote = '', escaped = false;
        source = string(source);
        for (let index = 0; index <= source.length; index++) {
            const ch = source[index];
            if (escaped) { escaped = false; continue; }
            if (ch === '\\') { escaped = true; continue; }
            if (quote) { if (ch === quote) quote = ''; continue; }
            if (ch === '"' || ch === "'") { quote = ch; continue; }
            if (ch === '(' || ch === '[') depth++;
            if (ch === ')' || ch === ']') depth--;
            if ((ch === ';' && depth === 0) || index === source.length) {
                const part = source.slice(start, index).trim(); start = index + 1;
                const colon = part.indexOf(':');
                if (colon > 0) {
                    const name = part.slice(0, colon).trim();
                    let value = part.slice(colon + 1).trim();
                    const important = /\s*!important\s*$/i.test(value);
                    if (important) value = value.replace(/\s*!important\s*$/i, '').trim();
                    if (name && value) entries.push({ name: name.startsWith('--') ? name : name.toLowerCase(), value, priority: important ? 'important' : '' });
                }
            }
        }
        return entries;
    }
    const styleCache = new WeakMap();
    function styleDeclaration(element, computed) {
        const read = computed ? () => { const properties = call('computed_style', element); return keys(properties).map(name => ({ name, value: properties[name], priority: '' })); } : () => declarationEntries(element.getAttribute('style') || '');
        const write = entries => { if (computed) throw new TypeError('Computed styles are read-only.'); element.setAttribute('style', entries.map(entry => entry.name + ': ' + entry.value + (entry.priority ? ' !important' : '') + ';').join(' ')); };
        const api = {
            getPropertyValue(name) { name = string(name); const entries = read().filter(entry => entry.name === name); return entries.length ? entries[entries.length - 1].value : ''; },
            getPropertyPriority(name) { name = string(name); const entries = read().filter(entry => entry.name === name); return entries.length ? entries[entries.length - 1].priority : ''; },
            setProperty(name, value, priority) {
                name = string(name); value = value == null ? '' : string(value); priority = priority == null ? '' : string(priority).toLowerCase();
                if (priority !== '' && priority !== 'important') return;
                if (!name.startsWith('--')) name = name.toLowerCase();
                if (!/^--[^\s:;]+$|^-?[a-z][a-z0-9-]*$/i.test(name)) return;
                if (!value) { this.removeProperty(name); return; }
                const entries = read().filter(entry => entry.name !== name); entries.push({ name, value, priority }); write(entries);
            },
            removeProperty(name) { name = string(name); const old = this.getPropertyValue(name); write(read().filter(entry => entry.name !== name)); return old; },
            item(index) { const entry = read()[index]; return entry ? entry.name : ''; },
            toString() { return read().map(entry => entry.name + ': ' + entry.value + (entry.priority ? ' !important' : '') + ';').join(' '); }
        };
        return new Proxy(api, {
            get(target, key) {
                if (key === 'cssText') return read().map(entry => entry.name + ': ' + entry.value + (entry.priority ? ' !important' : '') + ';').join(' ');
                if (key === 'length') return read().length;
                if (typeof key === 'symbol') { if (key === Symbol.iterator) return function* () { for (const entry of read()) yield entry.name; }; return undefined; }
                if (key in target) return typeof target[key] === 'function' ? target[key].bind(target) : target[key];
                if (/^\d+$/.test(key)) return target.item(Number(key));
                return target.getPropertyValue(camelToCss(key));
            },
            set(target, key, value) {
                if (computed) throw new TypeError('Computed styles are read-only.');
                if (key === 'cssText') { element.setAttribute('style', string(value)); return true; }
                target.setProperty(camelToCss(key), value); return true;
            }
        });
    }
    class GenezElement extends GenezNode {
        get content() { return this.localName === 'template' && this.namespaceURI === 'http://www.w3.org/1999/xhtml' ? wrap(call('template_content', this)) : undefined; }
        get tagName() { return this.nodeName; }
        get localName() { return metadata.get(this).tag; }
        get namespaceURI() { return metadata.get(this).namespace || null; }
        get id() { return this.getAttribute('id') || ''; }
        set id(value) { this.setAttribute('id', value); }
        get className() { return this.getAttribute('class') || ''; }
        set className(value) { this.setAttribute('class', value); }
        get innerText() { return this.textContent; }
        set innerText(value) { this.textContent = value; }
        get innerHTML() { return call('serialize', this, { inner: true }); }
        set innerHTML(value) { call('set_inner_html', this, { value: string(value) }); }
        get outerHTML() { return call('serialize', this, { inner: false }); }
        set outerHTML(value) { const parent = this.parentNode; if (!parent) return; const fragment = document.createDocumentFragment(); fragment.innerHTML = value; parent.insertBefore(fragment, this); parent.removeChild(this); }
        get attributes() { const attrs = info(this).attrs; return list(keys(attrs).map(name => ({ name, value: attrs[name] }))); }
        getAttribute(name) { return call('attribute', this, { name: this.namespaceURI === 'http://www.w3.org/1999/xhtml' ? string(name).toLowerCase() : string(name) }); }
        setAttribute(name, value) { call('set_attribute', this, { name: string(name), value: string(value) }); }
        removeAttribute(name) { call('remove_attribute', this, { name: string(name) }); }
        hasAttribute(name) { return this.getAttribute(name) !== null; }
        toggleAttribute(name, force) { const active = force === undefined ? !this.hasAttribute(name) : !!force; if (active) this.setAttribute(name, ''); else this.removeAttribute(name); return active; }
        matches(selector) { return call('matches', this, { selector: string(selector) }); }
        closest(selector) { for (let node = this; node; node = node.parentElement) if (node.matches(selector)) return node; return null; }
        get style() { if (!styleCache.has(this)) styleCache.set(this, styleDeclaration(this)); return styleCache.get(this); }
        set style(value) { this.style.cssText = value; }
        get classList() {
            const element = this;
            const tokens = () => element.className.split(/\s+/).filter(Boolean);
            const check = value => { value = string(value); if (!value || /\s/.test(value)) throw new TypeError('Invalid class token'); return value; };
            return {
                contains(value) { return tokens().includes(check(value)); },
                add(...values) { element.className = [...new Set([...tokens(), ...values.map(check)])].join(' '); },
                remove(...values) { const removed = values.map(check); element.className = tokens().filter(value => !removed.includes(value)).join(' '); },
                toggle(value, force) { value = check(value); const active = force === undefined ? !this.contains(value) : !!force; if (active) this.add(value); else this.remove(value); return active; },
                replace(previous, next) { previous = check(previous); next = check(next); const values = tokens(); if (!values.includes(previous)) return false; element.className = [...new Set(values.map(value => value === previous ? next : value))].join(' '); return true; },
                item(index) { return tokens()[index] || null; }, get length() { return tokens().length; },
                get value() { return element.className; }, set value(value) { element.className = value; },
                [Symbol.iterator]() { return tokens()[Symbol.iterator](); }, toString() { return element.className; }
            };
        }
        get dataset() {
            const element = this;
            const attribute = key => 'data-' + string(key).replace(/[A-Z]/g, letter => '-' + letter.toLowerCase());
            const dataKeys = () => element.attributes.filter(entry => entry.name.startsWith('data-')).map(entry => entry.name.slice(5).replace(/-([a-z])/g, (_, letter) => letter.toUpperCase()));
            return new Proxy(Object.create(null), {
                get(_, key) { return typeof key === 'symbol' ? undefined : element.getAttribute(attribute(key)) ?? undefined; },
                set(_, key, value) { element.setAttribute(attribute(key), value); return true; },
                deleteProperty(_, key) { element.removeAttribute(attribute(key)); return true; },
                ownKeys() { return dataKeys(); },
                has(_, key) { return element.hasAttribute(attribute(key)); },
                getOwnPropertyDescriptor(_, key) { return dataKeys().includes(key) ? { enumerable: true, configurable: true } : undefined; }
            });
        }
        get value() { return this.getAttribute('value') || ''; }
        set value(value) { this.setAttribute('value', value); }
        get href() { return this.getAttribute('href') || ''; }
        set href(value) { this.setAttribute('href', value); }
        get src() { return this.getAttribute('src') || ''; }
        set src(value) { this.setAttribute('src', value); }
        get hidden() { return this.hasAttribute('hidden'); }
        set hidden(value) { this.toggleAttribute('hidden', !!value); }
        get disabled() { return this.hasAttribute('disabled'); }
        set disabled(value) { this.toggleAttribute('disabled', !!value); }
        get checked() { return this.hasAttribute('checked'); }
        set checked(value) { this.toggleAttribute('checked', !!value); }
        click() { if (!this.disabled) this.dispatchEvent(new GenezEvent('click', { bubbles: true, cancelable: true })); }
    }
    class GenezDocument extends GenezNode {
        get documentElement() { return this.children.find(element => element.localName === 'html') || null; }
        get head() { return this.querySelector('head'); }
        get body() { return this.querySelector('body'); }
        get readyState() { return readyState; }
        get URL() { return seed.url; }
        get documentURI() { return seed.url; }
        get location() { return location; }
        get currentScript() { return null; }
        get title() { const title = this.querySelector('title'); return title ? title.textContent : ''; }
        set title(value) { let title = this.querySelector('title'); if (!title) { title = this.createElement('title'); (this.head || this.documentElement || this).appendChild(title); } title.textContent = value; }
        get cookie() { return ''; }
        set cookie(_) { throw new Error('document.cookie is isolated from the JavaScript realm.'); }
        createElement(tag) { return create(1, string(tag).toLowerCase(), 'http://www.w3.org/1999/xhtml'); }
        createElementNS(namespace, tag) { return create(1, tag, namespace == null ? '' : string(namespace)); }
        createTextNode(value) { return create(3, string(value)); }
        createComment(value) { return create(8, string(value)); }
        createDocumentFragment() { return create(11, ''); }
        getElementById(identifier) { return wrap(call('find_id', this, { value: string(identifier) })); }
        write() { throw new Error('document.write is unavailable.'); }
        writeln() { this.write(); }
    }
    Object.defineProperty(GenezNode.prototype, 'innerHTML', {
        get() { return call('serialize', this, { inner: true }); },
        set(value) { call('set_inner_html', this, { value: string(value) }); }
    });
    document = wrap(seed.root);
    const hostMatch = /^([a-z]+:)\/\/([^/]+)/i.exec(seed.url);
    const location = Object.freeze({ href: seed.url, protocol: hostMatch ? hostMatch[1] : '', host: hostMatch ? hostMatch[2] : '', toString() { return seed.url; } });
    class GenezEvent {
        constructor(type, options) { options = options || {}; events.set(this, { type: string(type), bubbles: !!options.bubbles, cancelable: !!options.cancelable, composed: !!options.composed, canceled: false, target: null, currentTarget: null, phase: 0, dispatching: false, stopped: false, immediate: false, passive: false, path: [] }); }
        get type() { return eventState(this).type; }
        get bubbles() { return eventState(this).bubbles; }
        get cancelable() { return eventState(this).cancelable; }
        get composed() { return eventState(this).composed; }
        get defaultPrevented() { return eventState(this).canceled; }
        get target() { return eventState(this).target; }
        get currentTarget() { return eventState(this).currentTarget; }
        get eventPhase() { return eventState(this).phase; }
        get isTrusted() { return false; }
        preventDefault() { const value = eventState(this); if (value.cancelable && !value.passive) value.canceled = true; }
        stopPropagation() { eventState(this).stopped = true; }
        stopImmediatePropagation() { const value = eventState(this); value.immediate = true; value.stopped = true; }
        composedPath() { return eventState(this).path.slice(); }
    }
    for (const name of keys({ ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11 })) {
        const value = { ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11 }[name];
        Object.defineProperty(GenezNode, name, { value }); Object.defineProperty(GenezNode.prototype, name, { value });
    }
    for (const name of keys({ NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 })) {
        const value = { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 }[name];
        Object.defineProperty(GenezEvent, name, { value }); Object.defineProperty(GenezEvent.prototype, name, { value });
    }
    class GenezCustomEvent extends GenezEvent { constructor(type, options) { super(type, options); this.detail = options && options.detail !== undefined ? options.detail : null; } }
    function unsupported(name) { return function () { throw new Error(name + ' is unavailable in this isolated realm.'); }; }
    const console = {};
    for (const level of ['log', 'info', 'warn', 'error', 'debug']) console[level] = function (...values) {
        if (messages.length >= 100) return;
        const printable = values.map(value => { if (value && typeof value === 'object') { try { return stringify(value); } catch (_) {} } return string(value); }).join(' ');
        messages.push((level + ': ' + printable).slice(0, 2048));
    };
    Object.defineProperties(globalThis, {
        window: { value: globalThis }, self: { value: globalThis }, document: { value: document },
        navigator: { value: Object.freeze({ userAgent: seed.user_agent, platform: 'Genez', language: 'fr', languages: Object.freeze(['fr']) }) },
        location: { value: location }, console: { value: Object.freeze(console) },
        innerWidth: { get() { return call('viewport', undefined).width; } }, innerHeight: { get() { return call('viewport', undefined).height; } },
        getComputedStyle: { value(element) { call('computed_style', element); return styleDeclaration(element, true); } },
        Node: { value: GenezNode }, Element: { value: GenezElement }, HTMLElement: { value: GenezElement },
        Document: { value: GenezDocument }, EventTarget: { value: GenezEventTarget }, Event: { value: GenezEvent }, CustomEvent: { value: GenezCustomEvent },
        fetch: { value: unsupported('fetch') }, XMLHttpRequest: { value: unsupported('XMLHttpRequest') },
        WebSocket: { value: unsupported('WebSocket') }, Worker: { value: unsupported('Worker') },
        setTimeout: { value: unsupported('setTimeout') }, setInterval: { value: unsupported('setInterval') }, requestAnimationFrame: { value: unsupported('requestAnimationFrame') },
        localStorage: { get: unsupported('localStorage') }, sessionStorage: { get: unsupported('sessionStorage') }, indexedDB: { get: unsupported('IndexedDB') }
    });
    globalThis.addEventListener = (type, callback, options) => addListener(globalThis, type, callback, options);
    globalThis.removeEventListener = (type, callback, options) => removeListener(globalThis, type, callback, options);
    globalThis.dispatchEvent = event => dispatch(globalThis, event);
    globalThis.queueMicrotask = callback => { if (typeof callback !== 'function') throw new TypeError('Callback required'); Promise.resolve().then(callback); };
    let readyDispatched = false;
    return function snapshot(stage, selector, type) {
        if (stage === 'ready') {
            if (!readyDispatched) {
                readyDispatched = true; readyState = 'interactive';
                dispatch(document, new GenezEvent('DOMContentLoaded', { bubbles: true }));
                readyState = 'complete'; dispatch(globalThis, new GenezEvent('load'));
            }
            return undefined;
        }
        if (stage === 'resize') { dispatch(globalThis, new GenezEvent('resize')); return undefined; }
        if (stage === 'dispatch') {
            const target = query(document, selector)[0];
            if (!target) throw new Error('Event target selector did not match an element.');
            return !dispatch(target, new GenezEvent(type, { bubbles: true, cancelable: true }));
        }
        return stringify({ title: document.title, console: messages, errors: diagnostics });
    };
})()
