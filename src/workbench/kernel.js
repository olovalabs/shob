// Trusted project code, with one persistent lexical environment per pane.
const vm = require("node:vm");
const {format, inspect} = require("node:util");
const lines = require("node:readline").createInterface({input: process.stdin});
const limit = 16000;
let output, truncated;
const log = (...args) => {
    if (truncated) return;
    const text = format(...args) + "\n";
    const remaining = limit - output.length;
    truncated = text.length > remaining;
    output += text.slice(0, remaining);
    if (truncated && /[\uD800-\uDBFF]$/.test(output)) output = output.slice(0, -1);
};
const session = vm.createContext({require, Buffer, setTimeout, clearTimeout,
    console: {log, info: log, warn: log, error: log, debug: log}});
(async () => {
    for await (const line of lines) {
        output = "";
        truncated = false;
        let ok = true;
        try {
            const result = await vm.runInContext(JSON.parse(line), session);
            if (!truncated && result !== undefined) log(inspect(result, {depth: 4, maxArrayLength: 50, maxStringLength: limit}));
        } catch (error) {
            ok = false;
            log(String(error));
        }
        process.stdout.write(JSON.stringify({ok, output, truncated}) + "\n");
    }
})();
