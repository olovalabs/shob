// Trusted project code, with one persistent lexical environment per pane.
const vm = require("node:vm");
const {format, inspect} = require("node:util");
const lines = require("node:readline").createInterface({input: process.stdin});
let output = "";
const log = (...args) => { output = (output + format(...args) + "\n").slice(0,16000); };
const session = vm.createContext({require, Buffer, setTimeout, clearTimeout,
    console: {log, info: log, warn: log, error: log, debug: log}});
(async () => {
    for await (const line of lines) {
        output = "";
        let ok = true;
        try {
            const result = await vm.runInContext(JSON.parse(line).code, session, {timeout: 25000});
            if (result !== undefined) log(inspect(result, {depth: 4, maxArrayLength: 50}));
        } catch (error) {
            ok = false;
            log(String(error));
        }
        process.stdout.write(JSON.stringify({ok, output}) + "\n");
    }
})();
