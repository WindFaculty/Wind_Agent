/** Rust packages whose program ships beside the desktop app; package and program have the same name. */
export const PROGRAMS = ["windagent-runtime-host", "windagent-code-service", "windagent-vm-service", "windagent-desktop-service", "windagent-gateway-service"];

export const packageArgs = (packages: string[]): string[] => packages.flatMap((name) => ["-p", name]);
