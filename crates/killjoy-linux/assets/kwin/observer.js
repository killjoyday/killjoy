// Killjoy KWin observer script (supports KWin 6 and KWin 5).
// Loaded over D-Bus via org.kde.kwin.Scripting.loadScript by killjoy-linux.
// Placeholders __BUS_NAME__ and __OBJECT_PATH__ are substituted before loading.

(function () {
    var BUS_NAME = "__BUS_NAME__";
    var OBJECT_PATH = "__OBJECT_PATH__";
    var INTERFACE = "day.killjoy.KWinObserver";

    var trackedWindow = null;
    var lastPayload = null;

    function serializeWindow(w) {
        if (!w) {
            return null;
        }
        return {
            id: w.internalId ? String(w.internalId) : "",
            resource_class: w.resourceClass ? String(w.resourceClass) : "",
            resource_name: w.resourceName ? String(w.resourceName) : "",
            desktop_file_name: w.desktopFileName ? String(w.desktopFileName) : "",
            caption: w.caption ? String(w.caption) : "",
            pid: typeof w.pid === "number" ? w.pid : 0
        };
    }

    function sendState(w) {
        var payload = JSON.stringify(serializeWindow(w));
        if (payload === lastPayload) {
            return;
        }
        lastPayload = payload;
        callDBus(BUS_NAME, OBJECT_PATH, INTERFACE, "ActiveWindowChanged", payload);
    }

    function onCaptionChanged() {
        if (trackedWindow) {
            sendState(trackedWindow);
        }
    }

    function onWindowActivated(w) {
        if (trackedWindow && trackedWindow.captionChanged) {
            try {
                trackedWindow.captionChanged.disconnect(onCaptionChanged);
            } catch (e) {}
        }
        trackedWindow = w || null;
        if (trackedWindow && trackedWindow.captionChanged) {
            try {
                trackedWindow.captionChanged.connect(onCaptionChanged);
            } catch (e) {}
        }
        sendState(trackedWindow);
    }

    if (workspace.windowActivated) {
        // KWin 6 API
        workspace.windowActivated.connect(onWindowActivated);
        onWindowActivated(workspace.activeWindow);
    } else if (workspace.clientActivated) {
        // KWin 5 API
        workspace.clientActivated.connect(onWindowActivated);
        onWindowActivated(workspace.activeClient);
    }
})();
