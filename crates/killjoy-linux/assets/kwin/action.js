// Killjoy KWin one-shot action script (list, close, or minimize windows).
// Loaded over D-Bus via org.kde.kwin.Scripting.loadScript by killjoy-linux.
// Placeholders __BUS_NAME__, __OBJECT_PATH__, __ACTION__, and __TARGET_IDS__
// are substituted before loading.

(function () {
    var BUS_NAME = "__BUS_NAME__";
    var OBJECT_PATH = "__OBJECT_PATH__";
    var INTERFACE = "day.killjoy.KWinAction";
    var ACTION = "__ACTION__";
    var TARGET_IDS = __TARGET_IDS__;

    function allWindows() {
        if (typeof workspace.windowList === "function") {
            return workspace.windowList();
        }
        if (typeof workspace.clientList === "function") {
            return workspace.clientList();
        }
        return [];
    }

    function isTarget(id) {
        for (var i = 0; i < TARGET_IDS.length; i++) {
            if (TARGET_IDS[i] === id) {
                return true;
            }
        }
        return false;
    }

    var windows = allWindows();
    var out = [];
    var affected = 0;

    for (var i = 0; i < windows.length; i++) {
        var w = windows[i];
        if (!w) {
            continue;
        }
        if (w.skipTaskbar && ACTION === "list") {
            continue;
        }
        var id = w.internalId ? String(w.internalId) : "";
        if (ACTION === "list") {
            out.push({
                id: id,
                resource_class: w.resourceClass ? String(w.resourceClass) : "",
                resource_name: w.resourceName ? String(w.resourceName) : "",
                desktop_file_name: w.desktopFileName ? String(w.desktopFileName) : "",
                caption: w.caption ? String(w.caption) : "",
                pid: typeof w.pid === "number" ? w.pid : 0
            });
        } else if (ACTION === "close" && isTarget(id)) {
            if (typeof w.closeWindow === "function") {
                w.closeWindow();
                affected += 1;
            }
        } else if (ACTION === "minimize" && isTarget(id)) {
            w.minimized = true;
            affected += 1;
        }
    }

    var payload = JSON.stringify({
        windows: out,
        affected: affected
    });
    callDBus(BUS_NAME, OBJECT_PATH, INTERFACE, "Result", payload);
})();
