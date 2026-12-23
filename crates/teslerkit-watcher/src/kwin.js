// Runs inside KWin: keeps the panel on top, and reports which app is in front.
// Plasma 5 says "client" where Plasma 6 says "window".
function appOf(window) {
    return window ? String(window.desktopFileName || window.resourceClass || "") : "";
}

function report(window) {
    callDBus("dev.teslerkit.Watcher", "/dev/teslerkit/Watcher", "dev.teslerkit.Watcher1",
        "WindowActivated", appOf(window));
}

function added(window) {
    if (appOf(window).toLowerCase() !== "dev.teslerkit.panel")
        return;
    window.keepAbove = true;
    window.onAllDesktops = true;
    if (workspace.windowAdded)
        workspace.activeWindow = window;
    else
        workspace.activeClient = window;
}

(workspace.windowAdded || workspace.clientAdded).connect(added);
(workspace.windowActivated || workspace.clientActivated).connect(report);
report(workspace.windowAdded ? workspace.activeWindow : workspace.activeClient);
