export function errCode(err: unknown): string {
  if (err && typeof err === "object" && "code" in err && typeof err.code === "string") return err.code;
  return "";
}

export function needsPassword(code: string, encrypted: boolean): boolean {
  return code === "PASSWORD_REQUIRED" || code === "BAD_PASSWORD" ||
    (encrypted && ["BAD_PASSWORD_OR_CORRUPT", "CHECKSUM_MISMATCH", "CHECKSUM_OR_PASSWORD"].includes(code));
}

/** Open a local archive for quick extraction, including archives with encrypted headers. */
export async function openForExtraction<T>(
  open: (password: string | null) => Promise<T>,
  prompt: (retry: boolean) => Promise<string | null>,
): Promise<{ view: T; pwd: string | null } | null> {
  let pwd: string | null = null;
  for (let attempt = 0; ; attempt++) {
    try {
      return { view: await open(pwd), pwd };
    } catch (err) {
      if (attempt >= 5 || !needsPassword(errCode(err), !!pwd)) throw err;
      pwd = await prompt(!!pwd);
      if (!pwd) return null;
    }
  }
}

export function dragOutcome(result: string, offscreen: boolean): "cancel" | "dropped" | "staged" {
  if (result === "Cancel") return "cancel";
  if (!offscreen && result === "Dropped") return "dropped";
  if (offscreen && result.startsWith("OffscreenStaged:") && result.slice("OffscreenStaged:".length).trim()) {
    return "staged";
  }
  throw new Error("未收到有效的拖出结果，请检查目标位置");
}
