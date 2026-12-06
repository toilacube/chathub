// Runs in each chat page before its own scripts. QtWebEngine handed Chathub every web
// notification through presentNotification; Chromium would show it on the desktop itself. This
// shim keeps them in the page and passes each one to Chathub as a console message
// "chathub:notify:{json}", so Chathub shows its notice and can fire the page's onclick later.
// It also applies the service's zoom, which Chathub keeps in the page's localStorage.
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
    }
    const notes = [];
    Object.defineProperty(window, "__chathubNotes", { value: notes });
    const announce = (title, options, note) => {
        const index = notes.push(note) - 1;
        say("chathub:notify:" + JSON.stringify({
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
