pragma Singleton
import QtQuick
import "Fa.js" as Fa
QtObject {
    // Settings mirrored from the engine
    property var s: ({})
    readonly property bool rtl: s["general.language"] === "فارسی"
    function tr(text) { return rtl && Fa.words[text] !== undefined ? Fa.words[text] : text }
    // Color themes, chosen in Settings > General
    readonly property var themes: ({
        "Graphite": { bg: "#111213", surface: "#191B1C", surfaceHigh: "#242728", border: "#303435", outline: "#6C7273", text: "#ECEEEE", textMuted: "#A2A8A9", primary: "#4DB6AC", primaryText: "#06211E" },
        "Midnight": { bg: "#0D1117", surface: "#151B26", surfaceHigh: "#202838", border: "#2C364A", outline: "#66738C", text: "#E8EDF7", textMuted: "#9DA9C0", primary: "#6EA8FE", primaryText: "#06152E" },
        "Forest": { bg: "#0F1410", surface: "#171E18", surfaceHigh: "#222C23", border: "#2E3A2F", outline: "#677868", text: "#EAF0EA", textMuted: "#9FB0A0", primary: "#7BC67E", primaryText: "#08210A" },
        "Violet": { bg: "#121017", surface: "#1B1823", surfaceHigh: "#272234", border: "#342E45", outline: "#726A89", text: "#EEEBF6", textMuted: "#ABA4C0", primary: "#B39DFF", primaryText: "#1C0F45" },
        "Rose": { bg: "#161012", surface: "#20181B", surfaceHigh: "#2E2226", border: "#3D2E33", outline: "#81696F", text: "#F6ECEE", textMuted: "#C0A6AC", primary: "#F48FB1", primaryText: "#3A0A1C" },
        "Amber": { bg: "#14120E", surface: "#1D1A14", surfaceHigh: "#2A251C", border: "#383125", outline: "#7C715B", text: "#F2EEE4", textMuted: "#B5AC97", primary: "#F2B84B", primaryText: "#2A1C00" },
        "Light": { bg: "#F2F4F4", surface: "#FFFFFF", surfaceHigh: "#E6EAEA", border: "#D3D9D9", outline: "#7D8687", text: "#16191A", textMuted: "#535B5C", primary: "#00695F", primaryText: "#FFFFFF" },
        "Neon": { bg: "#110C1F", surface: "#1B1430", surfaceHigh: "#281E46", border: "#362A5C", outline: "#7A6BA6", text: "#F6F2FF", textMuted: "#B7ABD8", primary: "#C8F53C", primaryText: "#17210A", danger: "#D81B60", success: "#2EE6C5" }
    })
    readonly property var p: themes[s["general.theme"]] || themes["Graphite"]
    // Color: semantic roles
    readonly property color bg: p.bg
    readonly property color surface: p.surface
    readonly property color surfaceHigh: p.surfaceHigh
    readonly property color border: p.border
    readonly property color outline: p.outline
    readonly property color text: p.text
    readonly property color textMuted: p.textMuted
    readonly property color primary: p.primary
    readonly property color primaryText: p.primaryText
    readonly property color danger: p.danger || "#C9404A"
    readonly property color dangerText: "#FFFFFF"
    readonly property color success: p.success || "#6FBF73"
    // Spacing on a 4 px grid
    readonly property int s1: 4
    readonly property int s2: 8
    readonly property int s3: 12
    readonly property int s4: 16
    readonly property int s6: 24
    // Type, radius, control height
    readonly property int caption: 12
    readonly property int body: 14
    readonly property int title: 18
    readonly property int radius: 8
    readonly property int radiusL: 12
    readonly property int control: 36
    // Aliases used by the v3 layout
    readonly property color panel: surface
    readonly property color raised: surfaceHigh
    readonly property color muted: textMuted
    readonly property color accent: primary
    readonly property color live: danger
    readonly property color ok: success
}
