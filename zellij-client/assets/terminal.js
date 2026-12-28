import { build_link_handler } from "./links.js";
import { isMobileViewport } from "./utils.js";

export const NATURAL_MIN_TOTAL_ROWS = 25;
export const MOBILE_LEGIBLE_FLOOR_PX = 16;

// drawImage on a composited WebGL canvas returns blank pixels unless
// preserveDrawingBuffer is set (needed by the pinch overlay snapshot); this must
// run before xterm.js's WebglAddon creates its context.
function ensurePreserveDrawingBuffer() {
    if (window.__zjPreserveDrawingBuffer) return;
    window.__zjPreserveDrawingBuffer = true;
    const orig = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (type, options) {
        if (type === "webgl" || type === "webgl2") {
            options = Object.assign({}, options || {}, {
                preserveDrawingBuffer: true,
            });
        }
        return orig.call(this, type, options);
    };
}

export function terminalConfigOptions(config) {
    const options = {};
    if (!config) {
        return options;
    }
    if (typeof config.font === "string" && config.font !== "") {
        options.fontFamily = config.font;
    }
    if (config.theme) {
        options.theme = config.theme;
    }
    if (typeof config.cursor_blink !== "undefined") {
        options.cursorBlink = config.cursor_blink;
    }
    if (typeof config.mac_option_is_meta !== "undefined") {
        options.macOptionIsMeta = config.mac_option_is_meta;
    }
    if (typeof config.cursor_style !== "undefined") {
        options.cursorStyle = config.cursor_style;
    }
    if (typeof config.cursor_inactive_style !== "undefined") {
        options.cursorInactiveStyle = config.cursor_inactive_style;
    }
    return options;
}

export function applyTerminalBackground(config) {
    const background = (config && config.theme && config.theme.background) || null;
    const body = document.querySelector("body");
    if (body) {
        body.style.background = background || "black";
    }
    const terminal = document.getElementById("terminal");
    if (terminal) {
        terminal.style.background = background;
    }
}

export function settleFontSize(term, fitAddon, config) {
    const fontSize = config ? config.font_size : undefined;
    const mobileViewport = isMobileViewport();
    const hasExplicitFontSize = typeof fontSize === "number" && fontSize > 0;
    const baseFontPx = hasExplicitFontSize ? fontSize : mobileViewport ? 24 : 12;
    applyFontSize(term, fitAddon, baseFontPx);
    const needsMobileDownscale =
        !hasExplicitFontSize &&
        mobileViewport &&
        term.rows < NATURAL_MIN_TOTAL_ROWS;
    if (needsMobileDownscale) {
        const downscaledPx = Math.max(
            Math.floor((baseFontPx * term.rows) / NATURAL_MIN_TOTAL_ROWS),
            MOBILE_LEGIBLE_FLOOR_PX
        );
        if (downscaledPx < baseFontPx) {
            applyFontSize(term, fitAddon, downscaledPx);
        }
    }
    applyTerminalBackground(config);
}

export function initTerminal(config) {
    ensurePreserveDrawingBuffer();
    const term = new Terminal(
        Object.assign(
            {
                fontFamily: "Monospace",
                allowProposedApi: true,
                scrollback: 0,
            },
            terminalConfigOptions(config)
        )
    );
    window.term = term;
    const fitAddon = new FitAddon.FitAddon();

    const { linkHandler, activateLink } = build_link_handler();
    const webLinksAddon = new WebLinksAddon.WebLinksAddon(
        activateLink,
        linkHandler
    );
    term.options.linkHandler = linkHandler;

    const webglAddon = new WebglAddon.WebglAddon();
    term.loadAddon(fitAddon);
    if (typeof ClipboardAddon !== "undefined") {
        term.loadAddon(new ClipboardAddon.ClipboardAddon());
    } else {
        installOsc52Copy(term);
    }
    term.loadAddon(webLinksAddon);
    webglAddon.onContextLoss((e) => {
        webglAddon.dispose();
    });
    term.loadAddon(webglAddon);
    term.open(document.getElementById("terminal"));
    // Take pastes before xterm.js's own handler (capture phase) so they go
    // through pasteIntoTerminal.
    term.element.addEventListener(
        "paste",
        (ev) => {
            const text =
                ev.clipboardData && ev.clipboardData.getData("text/plain");
            if (!text) {
                return;
            }
            ev.preventDefault();
            ev.stopPropagation();
            pasteIntoTerminal(term, text);
        },
        true
    );
    term.focus();
    return { term, fitAddon };
}

/**
 * Paste text into the terminal through xterm.js.
 *
 * The bundled xterm.js wraps a bracketed paste as ESC[200~ + text + ESC[201~
 * without touching the text, so pasted text that contains ESC[201~ would end the
 * paste early and the rest would reach the program as typed keys. Like newer
 * xterm.js releases, replace ESC with U+241B (␛) in a bracketed paste.
 * @param {Terminal} term
 * @param {string} text
 */
export function pasteIntoTerminal(term, text) {
    const bracketed =
        term.modes.bracketedPasteMode && !term.options.ignoreBracketedPasteMode;
    term.paste(bracketed ? text.replace(/\x1b/g, "\u241b") : text);
}

function installOsc52Copy(term) {
    term.parser.registerOscHandler(52, (data) => {
        const separator = data.indexOf(";");
        const payload = separator === -1 ? "" : data.slice(separator + 1);
        if (payload === "" || payload === "?" || !navigator.clipboard) {
            return true;
        }
        try {
            const bytes = Uint8Array.from(atob(payload), (c) => c.charCodeAt(0));
            navigator.clipboard
                .writeText(new TextDecoder().decode(bytes))
                .catch(() => {});
        } catch (e) {}
        return true;
    });
}

export const MIN_FONT_SIZE_PX = 6;
export const MAX_FONT_SIZE_PX = 96;

export function applyFontSize(term, fitAddon, requestedPx) {
    const requested =
        typeof requestedPx === "number" && requestedPx > 0
            ? requestedPx
            : term.options.fontSize || 12;
    const effective = clampFontSize(requested);
    if (term.options.fontSize !== effective) {
        term.options.fontSize = effective;
    }
    try {
        fitAddon.fit();
    } catch (e) {
    }
}

export function clampFontSize(px) {
    const n = Math.round(Number(px) || 0);
    if (n < MIN_FONT_SIZE_PX) return MIN_FONT_SIZE_PX;
    if (n > MAX_FONT_SIZE_PX) return MAX_FONT_SIZE_PX;
    return n;
}
