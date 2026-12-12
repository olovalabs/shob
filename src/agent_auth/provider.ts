// Run as an explicit extension, before session creation: first login has no model yet.
import { createInterface } from "node:readline/promises";
import { ModelRuntime, SettingsManager, getAgentDir } from "@earendil-works/pi-coding-agent";
import { getSupportedThinkingLevels } from "@earendil-works/pi-ai/models";
import { getBuiltinProviders } from "@earendil-works/pi-ai/providers/all";

function send(message, done?) {
    process.stdout.write(JSON.stringify(message) + "\n", done);
}

function catalog(runtime, builtins) {
    const rows = new Map();
    for (const { id, name, auth } of runtime.getProviders()) {
        const status = runtime.getProviderAuthStatus(id);
        rows.set(id, {
            provider: { id, name, custom: !builtins.has(id), ready: status.configured, source: status.source },
            methods: { oauth: !!auth.oauth, api_key: !!auth.apiKey?.login },
            models: [],
        });
    }
    // Pi applies credential-specific model filters when building this snapshot.
    for (const model of runtime.getAvailableSnapshot()) {
        rows.get(model.provider).models.push({ id: model.id, levels: getSupportedThinkingLevels(model) });
    }
    return [...rows.values()];
}

function interaction(input, key, signal) {
    const output = text => send({ type: "output", text });
    return {
        signal,
        async prompt(prompt) {
            const options = prompt.signal ? { signal: AbortSignal.any([signal, prompt.signal]) } : { signal };
            if (prompt.type === "select") {
                const choices = prompt.options.map((o, i) => `${i + 1}. ${o.label}`);
                while (true) {
                    send({ type: "prompt", text: [prompt.message, ...choices, "Enter a number:"].join("\n") });
                    const answer = await input.question("", options);
                    const choice = prompt.options[Number(answer) - 1];
                    if (choice) return choice.id;
                }
            }
            if (prompt.type === "secret") {
                while (!key) {
                    send({ type: "prompt", text: prompt.message });
                    key = (await input.question("", options)).trim();
                }
                // Pi expands !commands and $variables. Shob's key fields take literal values.
                const value = key.replaceAll("$", "$$$$").replace(/^!/, "$!");
                key = undefined;
                return value;
            }
            send({ type: "prompt", text: prompt.message });
            return input.question("", options);
        },
        notify(event) {
            if (event.type === "auth_url") {
                send({ type: "browser", url: event.url });
                if (event.instructions) output(event.instructions);
            } else if (event.type === "device_code") {
                output(`Open ${event.verificationUri} and enter code: ${event.userCode}`);
                if (event.openBrowserOnConfirm !== false) send({ type: "browser", url: event.verificationUri });
            } else if (event.type === "info" || event.type === "progress") {
                output(event.message);
            }
        },
    };
}

async function run(input) {
    const { action, provider, key, modelsPath } = JSON.parse(await input.question(""));
    const runtime = await ModelRuntime.create({
        modelsPath,
        refreshOnCreate: action === "catalog",
        signal: AbortSignal.timeout(15000),
    });
    if (action === "catalog") {
        if (runtime.getError()) return { type: "config_error" };
        return { type: "catalog", rows: catalog(runtime, new Set(getBuiltinProviders())) };
    }
    if (action === "remove" || action === "add") {
        if (getBuiltinProviders().includes(provider)) return { type: "reserved" };
        if (!runtime.getProvider(provider)) return { type: "config_error" };
    }
    if (action === "logout" || action === "remove") {
        await runtime.logout(provider);
    } else {
        if (action === "add" && (await runtime.listCredentials()).some(c => c.providerId === provider)) {
            return { type: "reserved" };
        }
        const settings = SettingsManager.create(process.cwd(), getAgentDir(), { projectTrusted: false });
        const auth = interaction(input, key, AbortSignal.timeout(600000));
        await runtime.login(provider, action === "oauth" ? "oauth" : "api_key", auth, {
            getDeviceId: () => settings.getOrCreateDeviceId(),
        });
        await settings.flush();
        if (action !== "add" && !process.env.PI_OFFLINE) {
            // Dynamic providers may have no models until their first authenticated refresh.
            const result = await runtime.refresh({ providers: [provider], signal: AbortSignal.timeout(15000) })
                .catch(() => undefined);
            if (!result || result.aborted || result.errors.size) {
                send({ type: "output", text: "Signed in. Pi could not refresh the online catalog." });
            }
        }
    }
    await runtime.settleCredentialWrites();
    return { type: "done" };
}

export default async function () {
    const input = createInterface({ input: process.stdin, terminal: false });
    // Provider exceptions can contain credentials. Only emit the allowlisted protocol.
    const result = await run(input).catch(() => ({ type: "failed" }));
    input.close();
    const { promise, resolve } = Promise.withResolvers<void>();
    send(result, resolve);
    await promise;
    process.exit(0);
}
