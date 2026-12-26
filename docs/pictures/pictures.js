// Turns each block ```mermaid of a page into a picture, in the theme that the reader has chosen.
//
// mdBook loads this file on every page. The large library beside it is loaded only on pages that
// have such a block. Nothing here needs a network. If anything fails, the text of the block stays
// where it is, so nobody loses the information. docs/style.md says how to write such blocks.
(() => {
    "use strict";

    const blocks = document.querySelectorAll("pre > code.language-mermaid");
    if (blocks.length === 0) {
        return;
    }

    // The names that mdBook gives to its dark themes.
    const DARK = ["coal", "navy", "ayu"];
    const isDark = () => DARK.some((name) => document.documentElement.classList.contains(name));

    // Colours for the two kinds of themes: text, lines, and for each kind of box its inside and its
    // edge. A block gives a box its kind with `:::kernel`. GitHub does not know these names and
    // draws all boxes alike, so a colour never says anything that is not in the text too.
    const LIGHT_COLOURS = {
        text: "#1c2733",
        line: "#51606f",
        note: "#f3f4f6",
        kinds: {
            default: ["#e8f0fb", "#4a6fa5"],
            kernel: ["#fdeed3", "#a86a12"],
            device: ["#e3f3e6", "#3f7f4d"],
            untrusted: ["#fbe5e5", "#ab3f3f"],
        },
    };
    const DARK_COLOURS = {
        text: "#e4e9f0",
        line: "#a3b1c2",
        note: "#2b313c",
        kinds: {
            default: ["#22324a", "#82a7dc"],
            kernel: ["#47351a", "#dda850"],
            device: ["#1f3b29", "#79bd8a"],
            untrusted: ["#472629", "#e08585"],
        },
    };

    // Returns the settings of the library for these colours.
    const settings = (colours) => {
        const [inside, edge] = colours.kinds.default;
        const kinds = Object.entries(colours.kinds)
            .filter(([kind]) => kind !== "default")
            .map(([kind, [fill, stroke]]) => {
                const shapes = ["rect", "circle", "path", "polygon"];
                const boxes = shapes.map((shape) => `.node.${kind} ${shape}`).join(", ");
                return `${boxes} { fill: ${fill} !important; stroke: ${stroke} !important; }`;
            });
        return {
            startOnLoad: false,
            securityLevel: "strict",
            suppressErrorRendering: true,
            theme: "base",
            // The lines of a sequence run behind its texts. An edge in the colour of the page keeps
            // the letters readable there.
            themeCSS: `${kinds.join("\n")}
                .messageText { stroke: var(--bg) !important; stroke-width: 6px; paint-order: stroke; }`,
            themeVariables: {
                darkMode: colours === DARK_COLOURS,
                background: "transparent",
                fontFamily: "'Open Sans', sans-serif",
                fontSize: "16px",
                textColor: colours.text,
                lineColor: colours.line,
                primaryColor: inside,
                primaryBorderColor: edge,
                primaryTextColor: colours.text,
                secondaryColor: colours.note,
                tertiaryColor: "transparent",
                clusterBkg: "transparent",
                clusterBorder: colours.line,
                titleColor: colours.text,
                edgeLabelBackground: colours.note,
                noteBkgColor: colours.note,
                noteTextColor: colours.text,
                noteBorderColor: colours.line,
                actorLineColor: colours.line,
                signalColor: colours.line,
                signalTextColor: colours.text,
                labelTextColor: colours.text,
                sequenceNumberColor: colours === DARK_COLOURS ? "#1c2733" : "#ffffff",
            },
            flowchart: {
                useMaxWidth: true,
                htmlLabels: true,
                padding: 10,
                nodeSpacing: 36,
                rankSpacing: 36,
            },
            sequence: {
                useMaxWidth: true,
                actorMargin: 24,
                width: 130,
                boxMargin: 6,
                messageMargin: 28,
                noteMargin: 8,
                diagramMarginX: 8,
                diagramMarginY: 8,
                mirrorActors: false,
            },
        };
    };

    // Each picture remembers its text, because the library needs it again for another theme.
    const pictures = Array.from(blocks, (code) => {
        const figure = document.createElement("figure");
        figure.className = "picture";
        return { text: code.textContent, pre: code.parentElement, figure };
    });

    let count = 0;
    const drawAll = async () => {
        const wasDark = isDark();
        window.mermaid.initialize(settings(wasDark ? DARK_COLOURS : LIGHT_COLOURS));
        for (const picture of pictures) {
            count += 1;
            try {
                const { svg } = await window.mermaid.render(`picture-${count}`, picture.text);
                picture.figure.innerHTML = svg;
                if (picture.pre.isConnected) {
                    picture.pre.replaceWith(picture.figure);
                }
            } catch (error) {
                // The text of the block stays. `cargo xtask gate docs` cannot see this mistake.
                console.error("This picture has a mistake:", error, picture.text);
                picture.pre.classList.add("broken-picture");
            }
        }
        return wasDark;
    };

    // One after the other: the library cannot draw in two themes at the same time.
    let drawn = null;
    let isBusy = false;
    const update = async () => {
        if (isBusy) {
            return;
        }
        isBusy = true;
        while (drawn !== isDark()) {
            drawn = await drawAll();
        }
        isBusy = false;
    };

    const library = document.createElement("script");
    // mdBook says on each page how to get from there to the top folder.
    library.src = `${path_to_root}pictures/mermaid.min.js`;
    library.addEventListener("load", async () => {
        // The library measures the text, so the letters must be there.
        await Promise.all([document.fonts.load("16px 'Open Sans'"), document.fonts.ready]);
        await update();
        const watcher = new MutationObserver(update);
        watcher.observe(document.documentElement, { attributeFilter: ["class"] });
        document.documentElement.dataset.pictures = "ready";
    });
    document.head.append(library);
})();
