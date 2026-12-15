// Test setup only. Checkpoints may reject upload admission before any bytes are consumed.
// Recreate the upload on explicit 429 only; never retry an unknown transport outcome.
export async function admitBlobUpload(sdk, upload, timeoutMs = 5000) {
  const deadline = performance.now() + timeoutMs;
  while (true) {
    const remaining = Math.ceil(deadline - performance.now());
    if (remaining <= 0) throw new sdk.HttpError(429, "blob fixture admission timed out (HTTP 429)");
    try { return await upload({ timeoutMs: remaining }); }
    catch (error) {
      if (!(error instanceof sdk.HttpError) || error.status !== 429) throw error;
      if (performance.now() >= deadline) throw new sdk.HttpError(429, "blob fixture admission timed out (HTTP 429)");
      await new Promise(resolve => setTimeout(resolve, Math.min(10, Math.max(0, deadline - performance.now()))));
    }
  }
}
