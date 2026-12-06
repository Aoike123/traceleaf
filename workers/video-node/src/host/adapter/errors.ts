export function errorRecord(err: unknown): Record<string, unknown> | undefined {
  try {
    if (typeof err === 'object' && err !== null) {
      return err as Record<string, unknown>;
    }
  } catch {
    return undefined;
  }
  return undefined;
}

function safeString(err: unknown): string {
  try {
    return String(err);
  } catch {
    return '[unknown error]';
  }
}

export function errorMessage(err: unknown): string {
  try {
    if (err instanceof Error) {
      return err.message || err.name || safeString(err);
    }
  } catch {
    // fallback below
  }
  try {
    const rec = errorRecord(err);
    if (rec && typeof rec.message === 'string' && rec.message.length > 0) {
      return rec.message;
    }
  } catch {
    // fallback below
  }
  return safeString(err);
}

export function errorCode(err: unknown): string | undefined {
  try {
    const rec = errorRecord(err);
    if (!rec) return undefined;
    return typeof rec.code === 'string' && rec.code.length > 0 ? rec.code : undefined;
  } catch {
    return undefined;
  }
}

export function errorStatus(err: unknown): number | undefined {
  const rec = errorRecord(err);
  if (!rec) return undefined;
  try {
    if (typeof rec.status === 'number' && Number.isFinite(rec.status)) return rec.status;
  } catch {
    // ignore throwing getter
  }
  try {
    if (typeof rec.statusCode === 'number' && Number.isFinite(rec.statusCode))
      return rec.statusCode;
  } catch {
    // ignore throwing getter
  }
  return undefined;
}
