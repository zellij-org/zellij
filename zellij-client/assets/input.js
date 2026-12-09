import { installImeBypass } from "./ime-bypass.js";
import {
    installSoftKeyboardCapture,
    suppressSoftKeyboardOnTouch,
    framedPaste,
} from "./soft-keyboard.js";
import { installCustomKeyHandler } from "./key-handler.js";
import { installMouseHandlers } from "./mouse.js";
import { createPinchController } from "./pinch.js";
import { installTouchGestures } from "./touch.js";
import { initMobilePan } from "./mobile-pan.js";

export { setSoftKeyboard } from "./soft-keyboard.js";

export function setupInputHandlers(term, fitAddon, sendFunction) {
    installImeBypass(term, sendFunction);
    installSoftKeyboardCapture(term, sendFunction);
    suppressSoftKeyboardOnTouch(term);
    installCustomKeyHandler(term, sendFunction);

    const terminalElement = document.getElementById("terminal");
    // Clipboard, middle-click and menu pastes reach xterm.js's textarea here.
    // Take them in the capture phase so xterm.js never handles one.
    terminalElement.addEventListener(
        "paste",
        (ev) => {
            const text = ev.clipboardData && ev.clipboardData.getData("text/plain");
            if (!text) {
                return;
            }
            ev.preventDefault();
            ev.stopPropagation();
            // term.paste would have cleared the selection, as typing does.
            term.clearSelection();
            const framed = framedPaste(text);
            if (framed) {
                sendFunction(framed);
            }
        },
        true
    );
    initMobilePan({ term });
    installMouseHandlers(term, terminalElement, sendFunction);

    const pinch = createPinchController(term);
    installTouchGestures({ term, terminalElement, sendFunction, pinch });

    term.onData((data) => {
        sendFunction(data);
    });

    term.onBinary((data) => {
        const buffer = new Uint8Array(data.length);
        for (let i = 0; i < data.length; ++i) {
            buffer[i] = data.charCodeAt(i) & 255;
        }
        sendFunction(buffer);
    });
}
