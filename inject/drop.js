// Runs in each chat page before the page's own scripts. Files dropped where the
// page does not take them would open in a browser window over the chat, as
// Chromium does with a file dropped on any page: refuse them there instead.
(() => {
    const refuse = event => {
        if (event.defaultPrevented)
            return; // the page takes them
        const target = event.composedPath()[0];
        if (target instanceof HTMLInputElement && target.type === "file")
            return; // takes files without a script
        event.preventDefault();
        event.dataTransfer.dropEffect = "none";
    };
    for (const type of ["dragover", "drop"]) {
        // Added again as each event starts, so it runs after every listener of the page's.
        window.addEventListener(type, event => {
            window.removeEventListener(type, refuse);
            // Text and links keep what the browser does with them.
            if (event.dataTransfer && event.dataTransfer.types.includes("Files"))
                window.addEventListener(type, refuse);
        }, true);
    }
})();
