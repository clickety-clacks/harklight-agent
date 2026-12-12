// Installed by Harklight Agent setup.
import { createHash } from "node:crypto";
import { mkdirSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { createConnection, createServer } from "node:net";
import { join } from "node:path";
import { createInterface } from "node:readline";

const socketDirectory = __HARKLIGHT_SOCKET_DIR__;

export default function (pi) {
    let server;
    let pending;
    const registration = join(socketDirectory, `${process.pid}.session`);
    const connections = new Set();

    function stop() {
        for (const socket of connections) socket.destroy();
        if (server) {
            rmSync(registration, { force: true });
            server.close();
            server = undefined;
        }
        pending = undefined;
    }

    function accepted(ctx, id) {
        return ctx.sessionManager.getEntries().some(
            (entry) => entry.type === "custom_message" &&
                entry.customType === "harklight" &&
                entry.details?.id === id,
        );
    }

    pi.on("session_start", (_event, ctx) => {
        stop();
        const file = ctx.sessionManager.getSessionFile();
        if (!file || (ctx.mode !== "tui" && ctx.mode !== "rpc")) return;

        mkdirSync(socketDirectory, { recursive: true, mode: 0o700 });
        const name = createHash("sha256").update(file).digest("hex").slice(0, 20);
        const address = join(socketDirectory, name);
        const receiver = createServer((socket) => {
            connections.add(socket);
            socket.on("error", () => socket.destroy());
            socket.on("close", () => connections.delete(socket));
            const input = createInterface({ input: socket });
            input.once("line", (line) => {
                const delivery = JSON.parse(line);
                if (accepted(ctx, delivery.id)) {
                    socket.end(delivery.id + "\n");
                    return;
                }
                if (pending?.id === delivery.id) {
                    pending.socket = socket;
                    return;
                }
                pending = { id: delivery.id, socket };
                pi.sendMessage({
                    customType: "harklight",
                    content: `Harklight update for session ${delivery.session}:\n${JSON.stringify(delivery.update)}`,
                    display: true,
                    details: { id: delivery.id },
                }, { triggerTurn: true, deliverAs: "followUp" });
            });
        });
        receiver.on("error", (error) => {
            if (server !== receiver || error.code !== "EADDRINUSE") return;
            const probe = createConnection(address);
            probe.on("connect", () => probe.end());
            probe.on("error", (failure) => {
                if (server !== receiver || failure.code !== "ECONNREFUSED") return;
                try {
                    unlinkSync(address);
                } catch (error) {
                    if (error.code !== "ENOENT") throw error;
                }
                receiver.listen(address);
            });
        });
        receiver.on("listening", () => {
            if (server === receiver) writeFileSync(registration, name);
        });
        server = receiver;
        receiver.listen(address);
    });

    pi.on("agent_settled", (_event, ctx) => {
        if (!pending) return;
        if (accepted(ctx, pending.id)) {
            pending.socket.end(pending.id + "\n");
        } else {
            pending.socket.end();
        }
        pending = undefined;
    });

    pi.on("session_shutdown", stop);
}
