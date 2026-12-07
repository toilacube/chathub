// Runs in each chat page before its own scripts. QtWebEngine handed Chathub every web
// notification through presentNotification; Chromium would show it on the desktop itself. This
// shim keeps them in the page and passes each one to Chathub as a console message
// "chathub:notify:{json}", so Chathub shows its notice and can fire the page's onclick later.
// It also applies the service's zoom, which Chathub keeps in the page's localStorage, and sends
// the page's icon.
(() => {
    const say = console.info.bind(console);
    if (window.top === window) say("chathub:log:scripts in " + (location.host || location.protocol));
    if (window.top === window) {
        let zoom = 1;
        try { zoom = parseFloat(localStorage.getItem("__chathubZoom") || "1") || 1; } catch (e) {}
        const apply = () => {
            if (document.documentElement) document.documentElement.style.zoom = zoom === 1 ? "" : String(zoom);
        };
        apply();
        document.addEventListener("DOMContentLoaded", apply);

        // The page's icon for the sidebar (QtWebEngine's `icon`), drawn to a 64 px PNG here, so
        // Chathub needs neither the network nor an .ico decoder: "chathub:icon:data:image/png...".
        // Sent again only when the page points at another icon.
        let sent = "";
        const failed = new Set();
        const size = l => Math.max(0, ...String(l.sizes || "").split(/\s+/).map(s => parseInt(s, 10) || 0));
        const sendIcon = async () => {
            const links = [...document.querySelectorAll('link[rel~="icon"], link[rel="apple-touch-icon"]')];
            const urls = links.sort((a, b) => size(b) - size(a)).map(l => l.href);
            if (location.origin.startsWith("http")) urls.push(location.origin + "/favicon.ico");
            for (const url of urls) {
                if (url === sent) return;
                if (failed.has(url)) continue;
                try {
                    const img = new Image();
                    img.crossOrigin = "anonymous";
                    img.src = url;
                    await img.decode();
                    const c = document.createElement("canvas");
                    c.width = c.height = 64;
                    c.getContext("2d").drawImage(img, 0, 0, 64, 64);
                    const png = c.toDataURL("image/png");
                    sent = url;
                    say("chathub:icon:" + png);
                    return;
                } catch (e) {
                    failed.add(url);
                }
            }
        };
        let timer = 0;
        const soon = () => { clearTimeout(timer); timer = setTimeout(sendIcon, 500); };
        addEventListener("load", () => {
            soon();
            // Single-page apps put their icon in later; follow it.
            new MutationObserver(soon).observe(document.head || document.documentElement,
                { subtree: true, childList: true, attributes: true, attributeFilter: ["href"] });
        });
    }
    const notes = [];
    Object.defineProperty(window, "__chathubNotes", { value: notes });
    // This load of the page: a reload starts the notes again from 0, so an index alone could
    // name a note of the page before.
    const page = Math.random().toString(36).slice(2) + Date.now().toString(36);
    Object.defineProperty(window, "__chathubPage", { value: page });
    const announce = (title, options, note) => {
        const index = notes.push(note) - 1;
        say("chathub:notify:" + JSON.stringify({
            page,
            index,
            title: String(title),
            body: String((options && options.body) || ""),
            tag: String((options && options.tag) || ""),
        }));
    };

    class ChathubNotification extends EventTarget {
        constructor(title, options = {}) {
            super();
            this.title = String(title);
            this.body = String(options.body || "");
            this.tag = String(options.tag || "");
            this.data = options.data ?? null;
            this.onclick = this.onclose = this.onshow = this.onerror = null;
            announce(title, options, this);
        }
        close() {
            this.dispatchEvent(new Event("close"));
            if (typeof this.onclose === "function") this.onclose(new Event("close"));
        }
        static get permission() { return "granted"; }
        static requestPermission(callback) {
            if (typeof callback === "function") callback("granted");
            return Promise.resolve("granted");
        }
    }
    window.Notification = ChathubNotification;

    // Pages that show notifications through their service worker registration.
    if (window.ServiceWorkerRegistration) {
        ServiceWorkerRegistration.prototype.showNotification = function (title, options = {}) {
            announce(title, options, new EventTarget());
            return Promise.resolve();
        };
    }

    // permissions.query must agree with Notification.permission.
    if (navigator.permissions && navigator.permissions.query) {
        const query = navigator.permissions.query.bind(navigator.permissions);
        navigator.permissions.query = descriptor =>
            descriptor && descriptor.name === "notifications"
                ? Promise.resolve({ state: "granted", status: "granted", onchange: null,
                                    addEventListener() {}, removeEventListener() {} })
                : query(descriptor);
    }
})();
