// Pure helper for the soft-keyboard committed-text contract: only backspace is
// time-window deduped. Paste / insert / speech must never drop intentional
// repeated characters merely because they match the previous char (#5826).
export function shouldDedupeCommittedChar(ch, elapsedMs, dedupeMs) {
    return ch === "\x7f" && elapsedMs < dedupeMs;
}

// A paste is data. Frame it here instead of through term.paste: xterm.js
// sends a paste unframed, as typed keys, until the first render enables
// bracketed paste, and it does not escape an end marker inside the text.
// As the server does, drop paste markers inside the text, then keep only
// tab, LF and CR from the control range. Send line breaks as CR, as
// xterm.js does. Returns "" for an empty paste.
export function framedPaste(text) {
    const body = withoutPasteMarkers(text)
        .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, "")
        .replace(/\r?\n/g, "\r");
    return body ? "\x1b[200~" + body + "\x1b[201~" : "";
}

// One pass, like the server's: a marker that removing another one completes
// is removed too.
function withoutPasteMarkers(text) {
    const out = [];
    for (const ch of text) {
        out.push(ch);
        if (ch === "~" && out.length >= 6) {
            const tail = out.slice(-6).join("");
            if (tail === "\x1b[200~" || tail === "\x1b[201~") {
                out.length -= 6;
            }
        }
    }
    return out.join("");
}

export function isCoarsePointerDevice() {
    if (window.matchMedia && window.matchMedia("(pointer: coarse)").matches) {
        return true;
    }
    if (typeof navigator !== "undefined" && navigator.maxTouchPoints > 0) {
        return true;
    }
    if ("ontouchstart" in window) {
        return true;
    }
    return /Mobi|Android|iPhone|iPad/i.test(navigator.userAgent);
}

export function installSoftKeyboardCapture(term, sendFunction) {
    if (!isCoarsePointerDevice()) {
        return;
    }
    if (typeof window.__zjSoftKbdCapture === "undefined") {
        window.__zjSoftKbdCapture = {
            installed: false,
            sendFn: sendFunction,
            element: null,
            // document.activeElement returns the shadow host (not the input) for a
            // closed shadow root, so focus state must be mirrored manually.
            isFocused: false,
        };
    }
    window.__zjSoftKbdCapture.sendFn = sendFunction;

    if (window.__zjSoftKbdCapture.installed) {
        return;
    }
    window.__zjSoftKbdCapture.installed = true;
    const state = window.__zjSoftKbdCapture;

    // The capture input steals focus on every tap, so xterm.js renders the cursor
    // with cursorInactiveStyle; mirror the active style so it stays visible.
    const syncInactiveCursorStyle = () => {
        const active = term.options.cursorStyle || "block";
        term.options.cursorInactiveStyle = active;
    };
    syncInactiveCursorStyle();
    window.__zjSyncInactiveCursorStyle = syncInactiveCursorStyle;

    // Firefox Android / GBoard no-op backspace on truly empty content, so keep the
    // input padded with the caret in the middle to give backspace something to delete.
    // Must NOT be a normal space: diff() strips PADDING_CHAR out of the inserted text,
    // which would swallow a genuinely typed space (U+0020). U+00A0 is non-typeable.
    const PADDING_CHAR = "\u00a0";
    const PADDING_LEN = 8;
    const CARET_OFFSET = PADDING_LEN / 2;
    const BASELINE = PADDING_CHAR.repeat(PADDING_LEN);

    const captureHost = document.createElement("div");
    captureHost.id = "zj-mobile-capture-host";
    captureHost.style.cssText =
        "position:fixed;top:0;left:0;" +
        "width:1px;height:1px;" +
        "opacity:0;pointer-events:none;" +
        "overflow:hidden;";
    captureHost.setAttribute("aria-hidden", "true");
    document.body.appendChild(captureHost);
    // Closed shadow root hides the input from password managers, whose content
    // scripts query input[type=password] and cannot pierce it.
    const captureShadow = captureHost.attachShadow({ mode: "closed" });

    const div = document.createElement("input");
    div.id = "zj-mobile-capture";
    // type="password" disables prediction/autocorrect/composition on every mobile
    // keyboard vendor, turning each tap into one immediate character.
    div.type = "password";
    div.setAttribute("autocomplete", "new-password");
    div.setAttribute("autocorrect", "off");
    div.setAttribute("autocapitalize", "off");
    div.setAttribute("spellcheck", "false");
    div.setAttribute("inputmode", "text");
    div.setAttribute("aria-hidden", "true");
    div.setAttribute("data-1p-ignore", "true");
    div.setAttribute("data-lpignore", "true");
    div.setAttribute("data-bwignore", "true");
    div.setAttribute("data-form-type", "other");
    div.setAttribute("data-dashlane-ignore", "true");
    div.tabIndex = -1;
    // Kept 1x1 transparent rather than hidden: display:none / visibility:hidden
    // would dismiss the OS keyboard.
    div.style.cssText =
        "position:fixed;top:0;left:0;" +
        "width:1px;height:1px;" +
        "opacity:0;pointer-events:none;" +
        "border:0;padding:0;margin:0;" +
        "background:transparent;color:transparent;" +
        "caret-color:transparent;outline:none;" +
        "white-space:pre;overflow:hidden;" +
        "user-select:text;-webkit-user-select:text;";
    captureShadow.appendChild(div);
    state.element = div;

    const emitVisibility = (visible) => {
        window.dispatchEvent(
            new CustomEvent("zellij:soft-keyboard-visibility", {
                detail: { visible },
            })
        );
    };
    div.addEventListener("focus", () => {
        state.isFocused = true;
        emitVisibility(true);
    });
    div.addEventListener("blur", () => {
        state.isFocused = false;
        emitVisibility(false);
    });

    const setCaretToMiddle = () => {
        try {
            const pos = Math.min(CARET_OFFSET, div.value.length);
            div.setSelectionRange(pos, pos);
        } catch (_) {
        }
    };

    const resetBaseline = () => {
        div.value = BASELINE;
        setCaretToMiddle();
    };

    resetBaseline();

    // A single backspace tap fires two deleteContentBackward events ~5 ms apart;
    // this dedupe window merges them into one \x7f. It must NOT apply to inserted
    // text: pastes and intentional repeated characters (e.g. "ssh", "&&") arrive
    // in one input event and would otherwise lose every other identical char
    // (#5826 vs the duplication fixes for #4987/#4423/#4840).
    let lastBackspaceAt = null;
    const BACKSPACE_DEDUPE_MS = 8;
    const dispatchCh = (ch) => {
        if (ch === "\x7f") {
            const now = performance.now();
            if (
                lastBackspaceAt !== null &&
                shouldDedupeCommittedChar(ch, now - lastBackspaceAt, BACKSPACE_DEDUPE_MS)
            ) {
                return;
            }
            lastBackspaceAt = now;
        } else {
            lastBackspaceAt = null;
        }
        state.sendFn(ch);
    };

    const diff = (a, b) => {
        const minLen = Math.min(a.length, b.length);
        let prefixLen = 0;
        while (prefixLen < minLen && a[prefixLen] === b[prefixLen]) {
            prefixLen++;
        }
        let suffixLen = 0;
        const maxSuffix = minLen - prefixLen;
        while (
            suffixLen < maxSuffix &&
            a[a.length - 1 - suffixLen] === b[b.length - 1 - suffixLen]
        ) {
            suffixLen++;
        }
        const deletedCount = a.length - prefixLen - suffixLen;
        let inserted = b.slice(prefixLen, b.length - suffixLen);
        if (inserted.indexOf(PADDING_CHAR) !== -1) {
            inserted = inserted.split(PADDING_CHAR).join("");
        }
        return { deletedCount, inserted };
    };

    let lastText = BASELINE;

    div.addEventListener("input", (ev) => {
        const current = div.value;
        if (current === lastText) {
            return;
        }
        const { deletedCount, inserted } = diff(lastText, current);
        for (let i = 0; i < deletedCount; i++) {
            dispatchCh("\x7f");
        }
        for (const ch of inserted) {
            dispatchCh(ch);
        }
        lastText = current;

        if (ev.inputType === "deleteContentBackward") {
            div.value = BASELINE;
            lastText = BASELINE;
            setCaretToMiddle();
        }
    });

    // Read the clipboard here, which keeps the line breaks an <input> strips
    // from its value.
    div.addEventListener("paste", (ev) => {
        const text = ev.clipboardData && ev.clipboardData.getData("text/plain");
        if (!text) {
            return;
        }
        ev.preventDefault();
        // term.paste would have cleared the selection, as typing does.
        term.clearSelection();
        const framed = framedPaste(text);
        if (framed) {
            sendFunction(framed);
        }
    });

    // The input event only sees keys that edit the text, so named keys such as F2, Home or
    // Delete and Ctrl/Alt/Meta chords never reach it. They go to xterm.js's own keydown
    // handler instead, which encodes them as it would with its textarea focused and cancels
    // the event so browser shortcuts don't fire. Soft keyboards report text keys as
    // "Unidentified", and unmodified Backspace/Enter/Tab/Escape/arrows keep the handling below.
    const NEVER_FORWARDED = new Set([
        "Unidentified",
        "Process",
        "Dead",
        "Shift",
        "Control",
        "Alt",
        "AltGraph",
        "Meta",
    ]);
    const CAPTURE_KEYS = new Set([
        "Backspace",
        "Enter",
        "Tab",
        "Escape",
        "ArrowUp",
        "ArrowDown",
        "ArrowRight",
        "ArrowLeft",
    ]);
    const isKeyForXterm = (ev) => {
        if (ev.isComposing || NEVER_FORWARDED.has(ev.key)) {
            return false;
        }
        // Windows reports AltGr as Ctrl+Alt, but it types text the input event handles.
        if (ev.getModifierState && ev.getModifierState("AltGraph")) {
            return false;
        }
        if (ev.ctrlKey || ev.altKey || ev.metaKey) {
            return true;
        }
        if ([...ev.key].length === 1) {
            return false;
        }
        return ev.shiftKey || !CAPTURE_KEYS.has(ev.key);
    };
    // Only keydown is forwarded: xterm.js's keyup handler focuses its textarea, which would
    // dismiss the OS keyboard.
    const forwardToXterm = (ev) => {
        const core = term && term._core;
        if (!core || typeof core._keyDown !== "function") {
            return false;
        }
        core._keyDown(ev);
        return true;
    };

    div.addEventListener("keydown", (ev) => {
        if (isKeyForXterm(ev) && forwardToXterm(ev)) {
            return;
        }
        switch (ev.key) {
            case "Enter":
                ev.preventDefault();
                state.sendFn("\r");
                div.value = BASELINE;
                lastText = BASELINE;
                setCaretToMiddle();
                return;
            case "Tab":
                ev.preventDefault();
                state.sendFn("\t");
                return;
            case "Escape":
                ev.preventDefault();
                state.sendFn("\x1b");
                return;
            case "ArrowUp":
                ev.preventDefault();
                state.sendFn("\x1b[A");
                return;
            case "ArrowDown":
                ev.preventDefault();
                state.sendFn("\x1b[B");
                return;
            case "ArrowRight":
                ev.preventDefault();
                state.sendFn("\x1b[C");
                return;
            case "ArrowLeft":
                ev.preventDefault();
                state.sendFn("\x1b[D");
                return;
        }
    });

    // Only touch and pen gestures summon the OS keyboard. On a touchscreen laptop a mouse
    // click must leave focus with xterm.js, which encodes the keys the capture cannot.
    // `click` is not a PointerEvent in every browser, so it falls back to the type of the
    // pointerdown that started it.
    let lastPointerType = "";
    const isSoftKeyboardGesture = (ev) => {
        if (ev.type === "touchend") {
            return true;
        }
        const pointerType = ev.pointerType || lastPointerType;
        return pointerType === "touch" || pointerType === "pen";
    };

    // Mobile browsers honor programmatic focus() only inside a user gesture, so
    // re-focus the capture on every gesture to keep the OS keyboard summoned.
    const ensureCaptureFocused = (ev) => {
        if (!window.__zjSoftKbdEnabled || !isSoftKeyboardGesture(ev)) {
            return;
        }
        const target = ev && ev.target;
        if (
            target &&
            typeof target.closest === "function" &&
            target.closest(".zj-mobile-chrome")
        ) {
            return;
        }
        if (state.isFocused) {
            div.blur();
        }
        try {
            div.focus({ preventScroll: true });
        } catch (_) {
            div.focus();
        }
    };
    window.addEventListener("click", ensureCaptureFocused, { passive: true });
    window.addEventListener("touchend", ensureCaptureFocused, { passive: true });
    window.addEventListener(
        "pointerdown",
        (ev) => {
            lastPointerType = ev.pointerType;
            ensureCaptureFocused(ev);
        },
        { capture: true, passive: true }
    );
}

// inputmode="none" stops the OS keyboard auto-popping on tap while the textarea
// still processes hardware keypresses.
export function suppressSoftKeyboardOnTouch(term) {
    if (window.__zjSoftKbdSuppressed) {
        return;
    }
    if (!isCoarsePointerDevice()) {
        return;
    }
    window.__zjSoftKbdSuppressed = true;
    window.__zjSoftKbdEnabled = true;
    const apply = () => {
        const ta = term && term._core && term._core.textarea;
        if (!ta) {
            setTimeout(apply, 50);
            return;
        }
        ta.setAttribute("inputmode", "none");
    };
    apply();
}

export function setSoftKeyboard(term, on) {
    if (!isCoarsePointerDevice()) {
        return;
    }
    const ta = term && term._core && term._core.textarea;
    if (!ta) {
        return;
    }
    if (window.__zjSoftKbdEnabled === on) {
        return;
    }
    window.__zjSoftKbdEnabled = on;
    const capture = window.__zjSoftKbdCapture && window.__zjSoftKbdCapture.element;
    if (on) {
        if (capture) {
            capture.focus();
        } else {
            ta.removeAttribute("inputmode");
            ta.focus();
        }
    } else {
        if (capture) {
            capture.blur();
        }
        ta.setAttribute("inputmode", "none");
        ta.focus();
    }
}

export function toggleSoftKeyboard(term) {
    setSoftKeyboard(term, !window.__zjSoftKbdEnabled);
}
