import * as fs from "node:fs";
import { homedir } from "node:os";
import { dirname, isAbsolute, join } from "node:path";
import { createInterface, type Interface } from "node:readline/promises";
import { ModelRegistry } from "./config/model-registry";
import { ModelsConfigFile } from "./config/models-config";
import type { ModelsConfig } from "./config/models-config-schema";
import { Settings } from "./config/settings";
import { discoverSessionAuthStorage } from "./session/auth-broker-config";
import type { AuthStorage, CredentialOriginKind } from "./session/auth-storage";
import { PROVIDER_REGISTRY, getProviderDefinition } from "@shob/ai/registry";
import { getOAuthProviders, isLoginListed } from "@shob/ai/oauth";
import { listProvidersWithEnvKey } from "@shob/ai/env-api-key";
import { getBundledProviders } from "@shob/catalog/models";
import { resolveAuthBrokerConfig } from "@shob/ai/auth-broker/discover";
import { authPolicyFor, providerDisabledReason } from "@shob/catalog/compat/auth";
import { getSupportedEfforts } from "@shob/catalog/model-thinking";
import { type } from "@shob/types";
import { getAgentDir, isRecord, stringifyYamlConfig, stringProperty, withFileLock } from "@shob/utils";

// Only the capability fields sent by agent_auth/config.rs may be copied into models.yml.
const fieldsSchema = type({
    "input?": "string[]",
    "reasoning?": "boolean",
    "thinking?": {
        mode: "'effort'", efforts: "string[]", effortMap: { "[string]": "string" }, requiresEffort: "boolean",
    },
    "compat?": { "thinkingFormat?": "string", "reasoningDisableMode?": "string", "supportsReasoningEffort?": "boolean" },
});
const loginSchema = type({ action: "'oauth'", provider: "string" })
    .or({ action: "'api_key'", provider: "string", key: "string" });
const editSchema = type({
    action: "'add'", provider: "string", key: "string",
    definition: {
        name: "string", baseUrl: "string", api: "'openai-completions'", authHeader: "true", auth: "'oauth'",
        models: "string[]", fields: fieldsSchema,
    },
}).or({ action: "'update'", provider: "string", models: "string[]", fields: fieldsSchema })
    .or({ action: "'remove'", provider: "string" });
const requestSchema = type({ action: "'catalog'" })
    .or({ action: "'logout'", provider: "string" })
    .or(loginSchema).or(editSchema).onDeepUndeclaredKey("reject");

interface CatalogRow {
    provider: { id: string; name?: string; custom: boolean; ready: boolean; source?: CredentialOriginKind | "stored" };
    methods: { oauth: boolean; api_key: boolean };
    models: { id: string; levels: readonly string[] }[];
}

type Status = { type: "done" | "config_error" | "invalid_key" | "model_error" | "reserved" | "failed" };
type Reply = Status | { type: "catalog"; rows: CatalogRow[]; configWarning: boolean };
type Message = Reply | { type: "prompt" | "output"; text: string } | { type: "browser"; url: string };

const builtins = new Set([...getBundledProviders(), ...PROVIDER_REGISTRY.map(p => p.id)]);
const keyProviders = new Set(listProvidersWithEnvKey());
const done: Status = { type: "done" };
const configError: Status = { type: "config_error" };
const invalidKey: Status = { type: "invalid_key" };

function send(message: Message) {
    process.stdout.write(JSON.stringify(message) + "\n");
}

function catalog(registry: ModelRegistry, storage: AuthStorage, providers: NonNullable<ModelsConfig["providers"]>): CatalogRow[] {
    const logins = new Set(getOAuthProviders()
        .filter(p => p.available && isLoginListed(p, storage.credentials)).map(p => p.id));
    const rows = new Map<string, CatalogRow>();
    function row(id: string): CatalogRow {
        const existing = rows.get(id);
        if (existing) return existing;
        const config = providers[id];
        const custom = !!config && !builtins.has(id);
        const def = getProviderDefinition(id);
        const policy = authPolicyFor(id);
        const source = storage.keys.source(id);
        const stored = storage.credentials.has(id);
        const login = logins.has(id) && policy?.login?.kind;
        const key = custom ? config.auth !== "none" && !config.apiKey
            : login === "api-key" || (keyProviders.has(id) && policy?.apiKeyFormat !== "structured");
        const result: CatalogRow = {
            provider: {
                id, name: (config && stringProperty(config, "name")) ?? def?.name,
                custom, ready: !!source || storage.keys.keyless(id),
                source: stored ? "stored" : source?.kind,
            },
            methods: { oauth: !!login && login !== "api-key", api_key: !!key && !providerDisabledReason(id) },
            models: [],
        };
        rows.set(id, result);
        return result;
    }
    for (const id of builtins) {
        if (logins.has(id) || keyProviders.has(id) || storage.credentials.has(id)) row(id);
    }
    for (const id of Object.keys(providers)) row(id);
    for (const model of registry.getAvailable()) {
        const entry = row(model.provider);
        entry.provider.ready = true;
        const efforts = getSupportedEfforts(model);
        const off = !model.thinking?.requiresEffort || model.thinking?.suppressWhenOff;
        const levels = efforts.length && off ? ["off", ...efforts] : efforts;
        entry.models.push({ id: model.id, levels });
    }
    return [...rows.values()];
}

// Shob resolves !commands and environment variable names even for stored keys.
// The desktop fields accept literal credentials, never executable config values.
function literalKey(key: unknown): key is string {
    return typeof key === "string" && key.length <= 4096 && key.trim().length > 0 &&
        !/[\r\n\0]/.test(key) && !key.startsWith("!") && !process.env[key];
}

async function login(request: typeof loginSchema.infer, input: Interface, registry: ModelRegistry, storage: AuthStorage): Promise<Status> {
    const { provider } = request;
    const policy = authPolicyFor(provider);
    const apiKey = request.action === "api_key";
    const key = apiKey ? request.key : undefined;
    const signal = AbortSignal.timeout(600000);
    const ask = async (text: string) => {
        send({ type: "prompt", text });
        return (await input.question("", { signal })).trim();
    };
    const output = (text: string) => send({ type: "output", text });
    if (apiKey && policy?.login?.kind !== "api-key") {
        const value = key || await ask("Enter your API key:");
        if (!literalKey(value)) return invalidKey;
        await storage.credentials.upsert(provider, { type: "api_key", key: value, source: "login" });
    } else {
        // Delegate provider-specific setup, callback listeners, device codes,
        // paste-code fallback, consent and account selection to OMP.
        const identity = await storage.oauth.login(provider, {
            signal,
            onAuth({ url, instructions }) {
                if (apiKey && key) return;
                if (url) send({ type: "browser", url });
                if (instructions) output(instructions);
            },
            onProgress: output,
            async onPrompt({ message, placeholder, riskAcknowledgement, allowEmpty }) {
                const isKey = apiKey && !riskAcknowledgement;
                const value = (isKey && key) || await ask(placeholder ? `${message} (${placeholder})` : message);
                if (value.startsWith("!") || (isKey && (value || !allowEmpty) && !literalKey(value))) throw invalidKey;
                return value;
            },
        });
        if (!identity) return { type: "failed" };
        if (policy?.loginNotice) output(policy.loginNotice);
    }
    const target = getProviderDefinition(provider)?.storeCredentialsAs ?? provider;
    if (builtins.has(target) && !(process.env.SHOB_OFFLINE ?? process.env.PI_OFFLINE)) {
        await registry.refreshProvider(target, "online").catch(() => {
            output("Signed in. Shob could not refresh the online catalog.");
        });
    }
    return done;
}

async function logout(storage: AuthStorage, provider: string): Promise<Status> {
    for (const { id } of storage.credentials.list(provider)) {
        await storage.oauth.signOut(provider, id);
    }
    return done;
}

interface Config {
    path: string;
    text: string;
    data: Record<string, unknown>;
    providers: Record<string, unknown>;
}

function readConfig(path: string): Config {
    const text = fs.existsSync(path) ? fs.readFileSync(path, "utf8") : "";
    const data = text.trim() ? Bun.YAML.parse(text) : {};
    if (!isRecord(data)) throw configError;
    const providers = data.providers ??= {};
    if (!isRecord(providers)) throw configError;
    return { path, text, data, providers };
}

// Keep unrelated comments and formatting when editing a block-style mapping.
// For flow-style YAML use Shob's serializer. Reparse before publishing so no
// surprising YAML scalar conversion or indentation can change another entry.
function render(config: Config, changed: readonly string[]) {
    const { text, data, providers } = config;
    const lines = text.split("\n");
    const start = lines.findIndex(line => /^providers:\s*(?:#.*)?$/.test(line));
    if (start >= 0) {
        let end = start + 1;
        while (end < lines.length && !/^[^\s#]/.test(lines[end])) end++;
        const block = lines.slice(start + 1, end);
        const indent = block.find(line => /^\s+[^\s#]/.test(line))?.match(/^\s+/)?.[0] ?? "  ";
        for (const id of changed) {
            const index = block.findIndex(line => line.startsWith(`${indent}${id}:`));
            if (index >= 0) {
                let next = index + 1;
                while (next < block.length && block[next].startsWith(`${indent} `)) next++;
                block.splice(index, next - index);
            }
            if (Object.hasOwn(providers, id)) {
                const yaml = stringifyYamlConfig({ [id]: providers[id] });
                for (const line of yaml.trimEnd().split("\n")) block.push(indent + line);
            }
        }
        const patched = [...lines.slice(0, start + 1), ...block, ...lines.slice(end)].join("\n");
        try {
            if (Bun.deepEquals(Bun.YAML.parse(patched), data)) return patched;
        } catch { /* Non-block YAML is handled below. */ }
    }
    const yaml = stringifyYamlConfig(data);
    if (!Bun.deepEquals(Bun.YAML.parse(yaml), data)) throw configError;
    return yaml;
}

async function publish(
    config: Config, changed: readonly string[], storage: AuthStorage, keys: Iterable<[string, string]>,
): Promise<Status> {
    const { path, text } = config;
    const temp = join(dirname(path), `.shob-${crypto.randomUUID()}.yml`);
    const added: string[] = [];
    try {
        fs.writeFileSync(temp, render(config, changed), { flag: "wx", mode: 0o600, flush: true });
        // A fresh registry validates the staged file against the bundled schema.
        if (new ModelRegistry(storage, temp).getError()) return configError;
        for (const [id, key] of keys) {
            await storage.credentials.upsert(id, { type: "api_key", key, source: "login" });
            added.push(id);
        }
        if ((fs.existsSync(path) ? fs.readFileSync(path, "utf8") : "") !== text) throw configError;
        fs.renameSync(temp, path);
        return done;
    } catch (error) {
        for (const id of added) await storage.credentials.remove(id);
        throw error;
    } finally {
        fs.rmSync(temp, { force: true });
    }
}

async function edit(request: typeof editSchema.infer, config: Config, storage: AuthStorage): Promise<Status> {
    const { action, provider } = request;
    const { providers } = config;
    if (builtins.has(provider)) return { type: "reserved" };
    const current = providers[provider];
    if (action === "add") {
        if (current || storage.credentials.has(provider) || storage.keys.source(provider)) return { type: "reserved" };
        const { key } = request;
        if (!literalKey(key)) return invalidKey;
        const { models, fields, ...definition } = request.definition;
        // Shared objects serialize as YAML anchors, coupling otherwise independent models.
        providers[provider] = { ...definition, models: models.map(id => ({ id, ...structuredClone(fields) })) };
        return publish(config, [provider], storage, [[provider, key]]);
    }
    if (!isRecord(current) || !Object.hasOwn(providers, provider)) return configError;
    if (action === "remove") {
        delete providers[provider];
        const result = await publish(config, [provider], storage, []);
        return result === done ? logout(storage, provider) : result;
    }
    const remaining = new Set(request.models);
    const models: Record<string, unknown>[] = [];
    if (!Array.isArray(current.models)) return { type: "model_error" };
    for (const model of current.models) {
        if (!isRecord(model) || typeof model.id !== "string") return configError;
        if (!remaining.delete(model.id)) {
            models.push(model);
            continue;
        }
        if ((model.api ?? current.api) !== "openai-completions") return { type: "model_error" };
        // Existing YAML may itself use aliases. Replace only the selected entry.
        const { compat, ...fields } = structuredClone(request.fields);
        const next: Record<string, unknown> = { ...model, ...fields };
        if (fields.reasoning !== undefined) {
            if (!fields.reasoning) delete next.thinking;
            if (model.compat !== undefined && !isRecord(model.compat)) return configError;
            const overrides: Record<string, unknown> = { ...model.compat };
            delete overrides.reasoningEffortMap;
            delete overrides.reasoningDisableMode;
            delete overrides.thinkingFormat;
            delete overrides.supportsReasoningEffort;
            Object.assign(overrides, compat);
            if (Object.keys(overrides).length) next.compat = overrides;
            else delete next.compat;
        }
        models.push(next);
    }
    if (remaining.size) return { type: "model_error" };
    providers[provider] = { ...current, models };
    return publish(config, [provider], storage, []);
}

// A refresh token belongs to its issuing OAuth client. Leave it, command-backed
// keys and hand-authored routes in the original installation. Shob's previous
// form stored only the endpoint, model capabilities and a separate API key.
function legacyDefinition(definition: unknown) {
    if (!isRecord(definition) || definition.api !== "openai-completions" || definition.authHeader !== true ||
        typeof definition.baseUrl !== "string" || !Array.isArray(definition.models) || !definition.models.length ||
        Object.keys(definition).some(k => !["name", "api", "baseUrl", "authHeader", "models"].includes(k))) return;
    const url = URL.parse(definition.baseUrl);
    if (!url || !["http:", "https:"].includes(url.protocol) || url.username || url.password) return;
    for (const model of definition.models) {
        if (!isRecord(model) || typeof model.id !== "string" || !model.id || Object.keys(model).some(k =>
            !["id", "input", "reasoning", "thinkingLevelMap", "compat"].includes(k))) return;
        const map = model.thinkingLevelMap;
        if (!map) continue;
        if (!isRecord(map) || (model.compat !== undefined && !isRecord(model.compat))) return;
        delete model.thinkingLevelMap;
        const efforts = ["minimal", "low", "medium", "high", "xhigh", "max"]
            .filter(level => typeof map[level] === "string");
        if (model.reasoning && efforts.length) {
            const effortMap = Object.fromEntries(efforts.map(level => [level, map[level]]));
            model.thinking = { mode: "effort", efforts, effortMap, requiresEffort: map.off === null };
            if (map.off === "none") {
                if (model.compat) model.compat.reasoningDisableMode = "none-effort";
                else model.compat = { reasoningDisableMode: "none-effort" };
            }
        }
        if (isRecord(model.compat) && !["openai", "openrouter", "zai", "qwen", "qwen-chat-template", "chat-template"]
            .includes(stringProperty(model.compat, "thinkingFormat") ?? "")) delete model.compat.thinkingFormat;
    }
    return { ...definition, auth: "oauth" };
}

async function migrate(path: string, storage: AuthStorage) {
    const dir = getAgentDir();
    const marker = join(dir, ".shob-import-v2");
    if (process.env.SHOB_CODING_AGENT_DIR || process.env.SHOB_CONFIG_DIR || process.env.SHOB_PROFILE ||
        process.env.PI_CODING_AGENT_DIR || process.env.PI_CONFIG_DIR || process.env.OMP_PROFILE ||
        process.env.PI_PROFILE || fs.existsSync(marker)) return;
    const old = join(homedir(), ".shob", "agent");
    const source = [join(homedir(), ".pi", "agent"), old, join(homedir(), ".shob")].find(d =>
        d !== dir && isAbsolute(d) && (fs.existsSync(join(d, "auth.json")) || fs.existsSync(join(d, "models.json"))));
    if (!source || await resolveAuthBrokerConfig({ agentDir: dir })) return;
    const read = (name: string) => {
        const file = join(source, name);
        return fs.existsSync(file) ? Bun.JSONC.parse(fs.readFileSync(file, "utf8")) : {};
    };
    let auth: Record<string, unknown>, models: Record<string, unknown>;
    try {
        const credentials = read("auth.json");
        const config = read("models.json");
        if (!isRecord(credentials) || !isRecord(config)) return;
        const providers = config.providers ?? {};
        if (!isRecord(providers)) return;
        auth = credentials;
        models = providers;
    } catch {
        // An unreadable legacy file must not disable the Shob provider catalog.
        return;
    }
    await withFileLock(path, async () => {
        if (fs.existsSync(marker)) return;
        await storage.credentials.poll();
        const config = readConfig(path);
        const { providers } = config;
        const keys = new Map<string, string>();
        const changed: string[] = [];
        for (const previous of new Set([...Object.keys(auth), ...Object.keys(models)])) {
            const id = previous === "opencode" ? "opencode-zen" : previous === "azure-openai-responses" ? "azure" : previous;
            if (!/^[a-zA-Z0-9_-]{1,128}$/.test(id) || id.startsWith("acp-") || id in providers ||
                keys.has(id) || storage.credentials.has(id) || storage.keys.source(id)) continue;
            const credential = auth[previous];
            const raw = isRecord(credential) && credential.type === "api_key" ? credential.key : undefined;
            const key = typeof raw === "string" && !raw.replaceAll("$$", "").includes("$")
                ? raw.replaceAll("$$", "$") : undefined;
            if (Object.hasOwn(models, previous)) {
                if (builtins.has(id)) continue;
                const definition = legacyDefinition(models[previous]);
                if (!definition) continue;
                providers[id] = definition;
                changed.push(id);
            } else if (!builtins.has(id) || !keyProviders.has(id)) continue;
            if (literalKey(key)) keys.set(id, key);
        }
        if (changed.length) {
            if (await publish(config, changed, storage, keys) !== done) return;
        } else {
            for (const [id, key] of keys) {
                await storage.credentials.upsert(id, { type: "api_key", key, source: "login" });
            }
        }
        // Disconnect and removal must not re-import a credential on next launch.
        fs.writeFileSync(marker, "", { flag: "wx", mode: 0o600 });
    });
}

async function run(input: Interface): Promise<Reply> {
    const request = requestSchema.assert(JSON.parse(await input.question("")));
    const settings = await Settings.init({ cwd: process.cwd() });
    const storage = await discoverSessionAuthStorage(undefined, { settings });
    try {
        if (request.action === "logout") return await logout(storage, request.provider);
        const registry = new ModelRegistry(storage, undefined, { settings });
        if (request.action === "oauth" || request.action === "api_key") {
            return await login(request, input, registry, storage);
        }
        const file = registry.modelsConfigPath();
        const path = fs.lstatSync(file, { throwIfNoEntry: false })?.isSymbolicLink() ? fs.realpathSync(file) : file;
        if (request.action !== "catalog") {
            if (registry.getError()) return configError;
            return await withFileLock(path, async () => {
                await storage.credentials.poll();
                return edit(request, readConfig(path), storage);
            });
        }
        // The registry retains usable entries on validation errors. Never migrate or
        // reparse rejected YAML as raw provider metadata, or expose raw diagnostics.
        if (!registry.getError()) await migrate(path, storage);
        await registry.refresh((process.env.SHOB_OFFLINE ?? process.env.PI_OFFLINE) ? "offline" : "online-if-uncached");
        const providers = ModelsConfigFile.relocate(file).load()?.providers ?? {};
        return { type: "catalog", rows: catalog(registry, storage, providers), configWarning: !!registry.getError() };
    } finally {
        storage.close();
    }
}

export default async function () {
    const input = createInterface({ input: process.stdin, terminal: false });
    // Provider exceptions can contain credentials. Only emit allowlisted events.
    const result = await run(input).catch((error: unknown): Status =>
        error === invalidKey ? invalidKey : error === configError ? configError : { type: "failed" });
    input.close();
    send(result);
}
