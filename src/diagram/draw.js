// Draws Mermaid with Pele, for `src/diagram.rs`. Gives the SVG, its width and
// its height, or nothing when Pele can't read it.
(source, maxWidth, fontSize) => {
    // Images could be files of this computer, and links can't be clicked.
    const options = { maxWidth, fontSize, links: false, images: false };

    const draw = (source) => {
        try {
            const { svg, width, height } = pele.render(source, options);
            return [svg, String(width), String(height)];
        } catch (error) {
            if (error instanceof pele.PeleError) return [];
            throw error;
        }
    };

    // Models forget that labels with brackets or quotes in them need quotes
    // around them, and that each box needs a name.
    const SHAPES = [
        ["([", "])"], ["[(", ")]"], ["((", "))"], ["[[", "]]"], ["{{", "}}"],
        ["[", "]"], ["(", ")"], ["{", "}"],
    ];
    const literal = (text) => text.replace(/[()[\]{}]/g, "\\$&");
    const quote = (label) => {
        const text = label.trim().replace(/^"(.*)"$/, "$1");
        return `"${text.replace(/"/g, "#quot;")}"`;
    };
    // A label ends where the line does, or where an arrow or a class follows.
    const after = String.raw`(?=\s*(?:$|;|&|:::|[<ox]?--|-\.|[<ox]?==|~~~))`;
    const shapes = SHAPES.map(
        ([open, close]) => `${literal(open)}(.+?)${literal(close)}${after}`,
    ).join("|");
    const node = new RegExp(String.raw`([\w-]+|(?<=(?:^|[>\-|&])\s*))(?:${shapes})`, "g");

    const repair = (source) => {
        let unnamed = 0;
        return source.split("\n").map((line) => {
            if (/^\s*(%%|style|classDef|class|linkStyle|click|direction)\b/.test(line)) return line;
            const title = line.match(/^(\s*subgraph\s+[\w-]+\s*)\[(.+)\]\s*$/);
            if (title) return `${title[1]}[${quote(title[2])}]`;
            return line
                .replace(/\|([^|]+)\|/g, (_, label) => `|${quote(label)}|`)
                .replace(node, (_, name, ...labels) => {
                    const shape = SHAPES.findIndex((_, ix) => labels[ix] !== undefined);
                    const [open, close] = SHAPES[shape];
                    name ||= `unnamed${++unnamed}`;
                    return name + open + quote(labels[shape]) + close;
                });
        }).join("\n");
    };

    const drawn = draw(source);
    if (drawn.length || !/^\s*(flowchart|graph)\b/m.test(source)) return drawn;
    return draw(repair(source));
}
