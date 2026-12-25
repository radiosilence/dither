import * as pulumi from "@pulumi/pulumi";
import { describe, expect, it } from "vitest";
import { cameraPorts, egress, environment, workerEnvironment } from "./dither.ts";

const base = {
  hostname: "dither.example",
  node: "box",
  signingKey: "k",
  workerToken: "t",
  bucket: { url: "s3://pics", endpoint: "https://r2.example", accessKeyId: "a", secretAccessKey: "b" },
};

const env = (args: Parameters<typeof environment>[0]) =>
  Object.fromEntries(environment(args).map((e) => [e.name, e.value]));

describe("environment", () => {
  it("keeps a floor of free space on the node's disk", () => {
    expect(env({ ...base, minFreeBytes: 1024 }).MIN_FREE_BYTES).toBe("1024");
  });

  it("refuses a bucket outside the cluster over plain HTTP", () => {
    expect(() =>
      environment({ ...base, bucket: { url: "s3://p", endpoint: "http://s3.example", accessKeyId: "a", secretAccessKey: "b" } }),
    ).toThrow("https");
  });

  it("leaves the disk floor to the service's default unless given one", () => {
    expect(env(base).MIN_FREE_BYTES).toBeUndefined();
  });

  it("uses a bucket when given one", () => {
    const e = env({
      ...base,
      bucket: { url: "s3://pics", endpoint: "https://r2.example", accessKeyId: "a", secretAccessKey: "b" },
    });
    expect(e.STORAGE).toBe("s3://pics");
    expect(e.AWS_ENDPOINT).toBe("https://r2.example");
    expect(e.AWS_REGION).toBe("auto");
  });

  it("takes videos by default, and can be told not to or given limits", () => {
    expect(env(base).VIDEO).toBeUndefined();
    expect(env({ ...base, video: false }).VIDEO).toBe("off");
    const e = env({ ...base, maxVideoBytes: 2e9, maxVideoSeconds: 600 });
    expect(e.MAX_VIDEO_BYTES).toBe("2000000000");
    expect(e.MAX_VIDEO_SECONDS).toBe("600");
  });

  it("gives a worker the queue and none of the store or the signing key", () => {
    const w = Object.fromEntries(
      workerEnvironment({ name: "lady", queue: "http://q:8081", token: "t", videoThreads: 4, pictures: 0 }).map(
        (e) => [e.name, e.value],
      ),
    );
    expect(w.QUEUE_URL).toBe("http://q:8081");
    expect(w.VIDEO_THREADS).toBe("4");
    expect(w.PICTURE_WORKERS).toBe("0");
    expect(w.VIDEO_WORKERS).toBeUndefined();
    expect(Object.keys(w).some((k) => k === "SIGNING_KEY" || k.startsWith("AWS") || k === "STORAGE")).toBe(false);
  });

  it("serves the worker API to workers on other nodes", () => {
    expect(env(base).WORKER_ADDR).toBe("0.0.0.0:8081");
  });

  it("answers cameras only when given the address they reach", () => {
    expect(Object.keys(env(base)).some((k) => k.startsWith("CAMERA"))).toBe(false);
    const e = env({ ...base, cameras: { address: "192.0.2.1" } });
    expect(e.CAMERA_IP).toBe("192.0.2.1");
    expect(e.CAMERA_PROXY_PROTOCOL).toBe("on");
  });

  it("leaves port 53 of the node's other addresses to its own resolver", () => {
    const published = cameraPorts("192.0.2.1").filter((port) => "hostPort" in port);
    expect(published).toHaveLength(2);
    for (const port of published) expect(port).toMatchObject({ hostPort: 53, hostIP: "192.0.2.1" });
  });

  it("gives the worker the disk's floor, which ffmpeg's files may not breach", () => {
    const w = Object.fromEntries(
      workerEnvironment({ name: "lady", queue: "http://q:8081", token: "t", minFreeBytes: 1024 }).map((e) => [
        e.name,
        e.value,
      ]),
    );
    expect(w.MIN_FREE_BYTES).toBe("1024");
  });

  it("reaches a bucket in the cluster over plain HTTP, with a cache on disk", () => {
    const e = env({
      ...base,
      bucket: {
        url: "s3://dither",
        endpoint: "http://garage:3900",
        region: "garage",
        accessKeyId: "a",
        secretAccessKey: "b",
        peer: { podLabels: { app: "garage" }, port: 3900 },
      },
      diskCacheBytes: 4096,
    });
    expect(e.AWS_ALLOW_HTTP).toBe("true");
    expect(e.AWS_REGION).toBe("garage");
    expect(e.DISK_CACHE_BYTES).toBe("4096");
    expect(env({ ...base, bucket: { url: "s3://p", endpoint: "https://r2", accessKeyId: "a", secretAccessKey: "b" } }).AWS_ALLOW_HTTP).toBeUndefined();
  });

  it("passes over a CDN's edges when there is one", async () => {
    const ranges = env({ ...base, trustedProxies: ["173.245.48.0/20", "2400:cb00::/32"] }).TRUSTED_PROXIES;
    expect(await new Promise((r) => pulumi.output(ranges).apply(r))).toBe("173.245.48.0/20,2400:cb00::/32");
    expect(env(base).TRUSTED_PROXIES).toBeUndefined();
    expect(env({ ...base, addressHeader: "CF-Connecting-IP" }).ADDRESS_HEADER).toBe("CF-Connecting-IP");
  });

  it("links to the public domain when there is one", () => {
    expect(env(base).PUBLIC_URL).toBe("https://dither.example");
    expect(env({ ...base, publicHostname: "pics.example" }).PUBLIC_URL).toBe("https://pics.example");
  });

  it("never puts a secret in the plain environment", () => {
    const e = environment({
      ...base,
      bucket: { url: "s3://pics", endpoint: "https://r2.example", accessKeyId: "KEY", secretAccessKey: "SECRET" },
    });
    expect(JSON.stringify(e)).not.toMatch(/KEY|SECRET|"k"|"t"/);
  });
});

describe("egress", () => {
  const peers = (args: Parameters<typeof egress>[0]) =>
    egress(args).flatMap((rule): Record<string, unknown>[] => [...rule.to]);

  it("leaves the cluster only for a bucket outside it", () => {
    const internet = (args: Parameters<typeof egress>[0]) => peers(args).some((p) => "ipBlock" in p);
    const bucket = { url: "s3://pics", endpoint: "https://r2.example", accessKeyId: "a", secretAccessKey: "b" };
    const inCluster = { ...bucket, endpoint: "http://garage:3900", peer: { podLabels: { app: "garage" }, port: 3900 } };
    expect(internet({ bucket: inCluster })).toBe(false);
    expect(internet({ bucket })).toBe(true);
  });

  it("reaches a bucket in the cluster, and nothing beyond it", () => {
    const bucket = {
      url: "s3://dither",
      endpoint: "http://garage:3900",
      accessKeyId: "a",
      secretAccessKey: "b",
      peer: { podLabels: { app: "garage" }, port: 3900 },
    };
    const rules = egress({ bucket });
    expect(rules.some((r) => r.to.some((p) => "ipBlock" in p))).toBe(false);
    expect(
      rules.some(
        (r) =>
          r.ports.some((p) => p.port === 3900) &&
          r.to.some((p) => "podSelector" in p && JSON.stringify(p.podSelector) === JSON.stringify({ matchLabels: { app: "garage" } })),
      ),
    ).toBe(true);
  });
});
