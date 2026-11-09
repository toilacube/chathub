// Runs in each chat page before the page's own scripts. It passes on the
// unread count the page gives its app icon, the number the service itself
// keeps, so Chatdock doesn't have to guess from the title. Chatdock hears it
// as a console message: "chatdock:badge:<count>", "<count>+" or "flag".
(() => {
    // Kept before the page can wrap the console with its own logger.
    const say = console.info.bind(console);
    let last = null;
    const report = value => {
        if (value === last)
            return;
        last = value;
        say("chatdock:badge:" + value);
    };

    // The Badging API: Telegram, WhatsApp and Messenger set it.
    const navigatorProto = Navigator.prototype;
    const set = navigatorProto.setAppBadge;
    const clear = navigatorProto.clearAppBadge;
    const quiet = promise => (promise ? promise.catch(() => {}) : Promise.resolve());
    navigatorProto.setAppBadge = function (count) {
        report(count === undefined ? "flag" : String(Math.max(0, Math.floor(Number(count)) || 0)));
        return quiet(set && set.apply(this, arguments));
    };
    navigatorProto.clearAppBadge = function () {
        report("0");
        return quiet(clear && clear.apply(this, arguments));
    };

    const host = location.hostname;

    // WhatsApp and Messenger set the badge only when installed as an app,
    // which a Chatdock window is.
    if (host === "web.whatsapp.com" || host === "messenger.com" || host.endsWith(".messenger.com")) {
        const matchMedia = window.matchMedia.bind(window);
        window.matchMedia = query => {
            const list = matchMedia(query);
            if (!/display-mode:\s*standalone/.test(String(query)))
                return list;
            return new Proxy(list, {
                get: (target, key) => {
                    if (key === "matches")
                        return true;
                    const value = target[key];
                    return typeof value === "function" ? value.bind(target) : value;
                },
            });
        };
    }

    // Zalo hands its count to the desktop app's bridge, $zapp, which the web
    // version leaves without updateBadgeCount; give it one. Until Zalo calls
    // it, read the badge on the Messages tab, which stops at "5+".
    if (host === "chat.zalo.me") {
        let exact = false;
        let zapp;
        Object.defineProperty(window, "$zapp", {
            configurable: true,
            get: () => zapp,
            set: value => {
                zapp = value;
                if (value && typeof value === "object" && typeof value.updateBadgeCount !== "function") {
                    value.updateBadgeCount = count => {
                        exact = true;
                        report(String(Math.max(0, Math.floor(Number(count)) || 0)));
                    };
                }
            },
        });
        setInterval(() => {
            if (exact)
                return;
            const tab = document.querySelector('[data-id="div_Main_TabMsg"]');
            if (!tab)
                return;
            const badge = tab.querySelector(".z-noti-badge");
            if (!badge) {
                report("0");
                return;
            }
            // The digits are icons: "fa-3_24_Line", or "fa-5_Plus_24_Line".
            const icon = badge.querySelector(".z-noti-badge__content");
            const match = icon && /\bfa-(\d+)(_Plus)?_24_Line\b/.exec(icon.className);
            report(match ? match[1] + (match[2] ? "+" : "") : "flag");
        }, 3000);
    }
})();
