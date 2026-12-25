import * as k8s from "@pulumi/kubernetes";
import * as pulumi from "@pulumi/pulumi";
import { VERSIONS } from "./versions.ts";

/**
 * A hostname the deployment should publish, and the workload answering it.
 * `service` is the name prefix: the Service is `<prefix>-service`.
 */
export type Route = { service: string; hostname: string };

export type Deployed = { routes: Route[] };

const NAME = "dither";
const PORT = 8080;
const METRICS_PORT = 9464;
/** The worker API's port: inside the cluster only, never through the ingress. */
const WORK_PORT = 8081;
/** Where cameras are answered in the pod, which may not listen below 1024. */
const CAMERA_PORT = 8443;
const CAMERA_DNS_PORT = 5353;
const WORKER = `${NAME}-worker`;
/** The uid the image runs as. */
const UID = 65532;
const SECRETS = "dither-secrets";

/** Private and link-local space: nothing the pod has business reaching. */
const PRIVATE = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "100.64.0.0/10"];

export type DitherArgs = {
  /** Where the app is used and signed in to. */
  hostname: string;
  /**
   * Where share links point, when the images have a domain of their own. That
   * domain serves the public pages and images only. Defaults to `hostname`.
   */
  publicHostname?: string;
  /** The node whose disk holds the state, by hostname. */
  node: string;
  /** Where on that node the database, uploads in progress and the disk cache live. */
  statePath?: string;
  /**
   * The Ed25519 key invites are signed with: 32 random bytes in base64, such
   * as `new random.RandomBytes("dither-signing-key", { length: 32 }).base64`,
   * or a PKCS#8 PEM. It is kept in a Secret, never beside the database's
   * copies in the bucket, so a copy of the bucket cannot forge an invite. A
   * new key withdraws every invite already sent.
   */
  signingKey: pulumi.Input<string>;
  /**
   * The S3-compatible bucket the images, uploads waiting for a worker and the
   * database's copies live in: Garage or MinIO in the cluster (with `peer`),
   * Cloudflare R2 or Hetzner outside it. `url` is `s3://bucket` or
   * `s3://bucket/prefix`.
   */
  bucket: {
    url: string;
    endpoint: string;
    region?: string;
    accessKeyId: pulumi.Input<string>;
    secretAccessKey: pulumi.Input<string>;
    /**
     * The store's pods, when it runs in the cluster (Garage, MinIO): the
     * egress policy lets dither reach them on `port`, the pods' own port
     * (not a Service's), and an `http://` endpoint is allowed. Without it,
     * the endpoint must be `https://`.
     */
    peer?: { podLabels: Record<string, string>; port: number; namespace?: string };
  };
  /**
   * A cache on the node's disk, in bytes, for a bucket elsewhere: what was
   * read or written recently, so it costs no round trip and is served while
   * the bucket is unreachable. Counts against the state disk's free space.
   */
  diskCacheBytes?: number;
  /**
   * Uploads are refused while a disk they write to (the state directory, and
   * the disk cache) has less than this free, so a full
   * store never fills a disk the node depends on. Unset, each disk keeps 15%
   * of its size free, above the kubelet's 10% eviction threshold.
   */
  minFreeBytes?: number;
  /**
   * A CDN's edge ranges, when one is in front, so visitors are counted by
   * their own address rather than the edge's.
   */
  trustedProxies?: pulumi.Input<string[]>;
  /**
   * The header those proxies put the client's address in, such as
   * Cloudflare's `CF-Connecting-IP`, for an ingress that does not keep their
   * `X-Forwarded-For`.
   */
  addressHeader?: string;
  maxUploadBytes?: number;
  /** The largest video taken (1 GB by default); `video: false` takes none. */
  maxVideoBytes?: number;
  /** The longest video taken, in seconds (30 minutes by default). */
  maxVideoSeconds?: number;
  video?: boolean;
  /** The web container's resources. It decodes nothing, so needs little beyond its cache. */
  limits?: { cpu: string; memory: string };
  requests?: { cpu: string; memory: string };
  /**
   * Answers cameras that upload to Frame.io by themselves, in its place. Each
   * is told to ask `address`, the node's public IPv4 address, for names, and
   * is sent back to it for `api.frame.io`. dither's name server takes port 53
   * of that address, over UDP and TCP, which the node's firewall has to let
   * in; the node's other addresses keep any resolver they have.
   * TLS on the node's port 443 for `api.frame.io` has to be passed on as it is
   * to the Service `dither-cameras`, with a PROXY protocol header (version 2)
   * before it: only dither has the certificate that cameras are given.
   */
  cameras?: { address: pulumi.Input<string> };
  /**
   * What workers present to the worker API: give each `createDitherWorker`
   * the same. Without a worker, uploads queue and nothing is made of them.
   */
  workerToken: pulumi.Input<string>;
};

/** A worker: a Deployment that makes uploads into images and videos. */
export type DitherWorkerArgs = {
  /** Names it: `dither-worker-<name>`. */
  name: string;
  /** Where it reaches the worker API: `createDither`'s `queue`. */
  queue: pulumi.Input<string>;
  /** What it presents there: the `workerToken` `createDither` was given. */
  token: pulumi.Input<string>;
  /** The node it runs on, by hostname; wherever it fits when unset. */
  node?: string;
  replicas?: number;
  /**
   * The processing budget (1 GiB by default) and one ffmpeg beside it: 2 CPUs
   * and 4Gi by default. ffmpeg's memory grows with its threads, so raise the
   * memory with the CPUs: 8 CPUs take about 3.5 GB from an 8K source.
   */
  limits?: { cpu: string; memory: string };
  requests?: { cpu: string; memory: string };
  /** Threads ffmpeg uses: one per CPU in `limits` by default. */
  videoThreads?: number;
  /** Pictures made at once: one per CPU in `limits` by default. */
  pictures?: number;
  /** Videos made at once (1 by default); 0 leaves them to other workers. */
  videos?: number;
  /** Room for an upload and what is made of it (16Gi by default). */
  scratch?: string;
  /** Free space ffmpeg's files may not take its disk below: 15% of the disk by default. */
  minFreeBytes?: number;
  /** dither's namespace, when the worker runs in another. */
  ditherNamespace?: string;
  /**
   * The bucket's pods, when it runs in the cluster (the bucket's `peer`): the
   * worker fetches uploads from it and puts what it makes into it directly,
   * at URLs dither signs, so its egress policy lets it reach them on `port`
   * (the pods' own). Without it the worker fetches and sends through
   * dither, which works anywhere but carries the bytes.
   */
  store?: { podLabels: Record<string, string>; port: number; namespace?: string };
  /**
   * Let the worker reach HTTPS beyond the cluster, for a bucket there (R2,
   * Hetzner), rather than send through dither. It runs ffmpeg on what
   * people upload, so this stays off unless that bucket is where it should
   * go directly.
   */
  externalBucket?: boolean;
};

/**
 * A worker's environment, apart from its token: where the queue is and what
 * it makes with how much. It holds neither the store's keys nor the sign-in;
 * the web process stores what it makes. Exported for its test.
 */
export function workerEnvironment(args: DitherWorkerArgs) {
  return [
    { name: "STATE_DIR", value: "/data/state" },
    { name: "QUEUE_URL", value: args.queue },
    ...(args.videoThreads ? [{ name: "VIDEO_THREADS", value: String(args.videoThreads) }] : []),
    ...(args.pictures !== undefined ? [{ name: "PICTURE_WORKERS", value: String(args.pictures) }] : []),
    ...(args.videos !== undefined ? [{ name: "VIDEO_WORKERS", value: String(args.videos) }] : []),
    // No file ffmpeg writes may take the disk below this floor.
    ...(args.minFreeBytes === undefined ? [] : [{ name: "MIN_FREE_BYTES", value: String(args.minFreeBytes) }]),
    { name: "RUST_LOG", value: "info" },
  ];
}

/** The container's environment, apart from the secrets. Exported for its test. */
export function environment(args: DitherArgs) {
  if (!args.bucket.peer && !args.bucket.endpoint.startsWith("https://")) {
    throw new Error("dither: a bucket outside the cluster must be reached over https");
  }
  const publicHost = args.publicHostname ?? args.hostname;
  return [
    { name: "BIND_ADDR", value: `0.0.0.0:${PORT}` },
    { name: "METRICS_ADDR", value: `0.0.0.0:${METRICS_PORT}` },
    { name: "APP_URL", value: `https://${args.hostname}` },
    { name: "PUBLIC_URL", value: `https://${publicHost}` },
    { name: "STATE_DIR", value: "/data/state" },
    { name: "STORAGE", value: args.bucket.url },
    { name: "AWS_ENDPOINT", value: args.bucket.endpoint },
    { name: "AWS_REGION", value: args.bucket.region ?? "auto" },
    // Plain HTTP only to a store inside the cluster, never across the internet.
    ...(args.bucket.peer && args.bucket.endpoint.startsWith("http://") ? [{ name: "AWS_ALLOW_HTTP", value: "true" }] : []),
    ...(args.diskCacheBytes ? [{ name: "DISK_CACHE_BYTES", value: String(args.diskCacheBytes) }] : []),
    ...(args.minFreeBytes === undefined ? [] : [{ name: "MIN_FREE_BYTES", value: String(args.minFreeBytes) }]),
    ...(args.trustedProxies
      ? [{ name: "TRUSTED_PROXIES", value: pulumi.output(args.trustedProxies).apply((r) => r.join(",")) }]
      : []),
    ...(args.addressHeader ? [{ name: "ADDRESS_HEADER", value: args.addressHeader }] : []),
    ...(args.maxUploadBytes ? [{ name: "MAX_UPLOAD_BYTES", value: String(args.maxUploadBytes) }] : []),
    ...(args.video === false ? [{ name: "VIDEO", value: "off" }] : []),
    ...(args.maxVideoBytes ? [{ name: "MAX_VIDEO_BYTES", value: String(args.maxVideoBytes) }] : []),
    ...(args.maxVideoSeconds ? [{ name: "MAX_VIDEO_SECONDS", value: String(args.maxVideoSeconds) }] : []),
    // Reached by workers on any node, with the token.
    { name: "WORKER_ADDR", value: `0.0.0.0:${WORK_PORT}` },
    ...(args.cameras
      ? [
          { name: "CAMERA_IP", value: args.cameras.address },
          { name: "CAMERA_ADDR", value: `0.0.0.0:${CAMERA_PORT}` },
          { name: "CAMERA_DNS_ADDR", value: `0.0.0.0:${CAMERA_DNS_PORT}` },
          { name: "CAMERA_PROXY_PROTOCOL", value: "on" },
        ]
      : []),
    { name: "RUST_LOG", value: "info" },
  ];
}

/**
 * The ports cameras reach. The name server's are of the one address: without a
 * `hostIP`, Cilium also answers the node's loopback, and takes port 53 there
 * from the resolver the node itself uses. Exported for its test.
 */
export function cameraPorts(address: pulumi.Input<string>) {
  const dns = { containerPort: CAMERA_DNS_PORT, hostPort: 53, hostIP: address };
  return [
    { name: "cameras", containerPort: CAMERA_PORT },
    { name: "dns", protocol: "UDP", ...dns },
    { name: "dns-tcp", protocol: "TCP", ...dns },
  ];
}

/**
 * What the pod may call: the cluster's resolver, the bucket's pods when it
 * runs in the cluster, and HTTPS beyond the cluster when it does not.
 * Exported for its test.
 */
export function egress(args: Pick<DitherArgs, "bucket">) {
  const bucketPeer = args.bucket.peer;
  // A pod selector alone matches pods in this namespace only.
  const peer = bucketPeer && {
    podSelector: { matchLabels: bucketPeer.podLabels },
    ...(bucketPeer.namespace
      ? { namespaceSelector: { matchLabels: { "kubernetes.io/metadata.name": bucketPeer.namespace } } }
      : {}),
  };
  return [
    {
      to: [{ namespaceSelector: { matchLabels: { "kubernetes.io/metadata.name": "kube-system" } } }],
      ports: [
        { protocol: "UDP", port: 53 },
        { protocol: "TCP", port: 53 },
      ],
    },
    ...(peer && bucketPeer ? [{ to: [peer], ports: [{ protocol: "TCP", port: bucketPeer.port }] }] : []),
    ...(!bucketPeer
      ? [{ to: [{ ipBlock: { cidr: "0.0.0.0/0", except: PRIVATE } }], ports: [{ protocol: "TCP", port: 443 }] }]
      : []),
  ];
}

/**
 * dither: one replica on one node, its SQLite database and uploads in
 * progress on that node's disk, and its images there too or in a bucket.
 */
export function createDither(provider: k8s.Provider, namespace: pulumi.Input<string>, args: DitherArgs) {
  const options = { provider };
  const labels = { app: NAME };
  const state = args.statePath ?? "/var/lib/dither";
  const secretRef = (key: string) => ({ valueFrom: { secretKeyRef: { name: SECRETS, key } } });

  const secret = new k8s.core.v1.Secret(
    SECRETS,
    {
      metadata: { name: SECRETS, namespace },
      stringData: {
        "signing-key": pulumi.output(args.signingKey),
        "worker-token": pulumi.output(args.workerToken),
        "s3-access-key-id": pulumi.output(args.bucket.accessKeyId),
        "s3-secret-access-key": pulumi.output(args.bucket.secretAccessKey),
      },
    },
    options,
  );

  const deployment = new k8s.apps.v1.Deployment(
    NAME,
    {
      metadata: { name: NAME, namespace, labels },
      spec: {
        replicas: 1,
        // One SQLite file on one node: a surge would put two writers on it.
        strategy: { type: "Recreate" },
        selector: { matchLabels: labels },
        template: {
          metadata: {
            labels,
            annotations: {
              "prometheus.io/scrape": "true",
              "prometheus.io/port": String(METRICS_PORT),
              "prometheus.io/path": "/metrics",
            },
          },
          spec: {
            nodeSelector: { "kubernetes.io/hostname": args.node },
            automountServiceAccountToken: false,
            enableServiceLinks: false,
            // Stopping lets an upload being processed finish and copies the
            // database a last time.
            terminationGracePeriodSeconds: 60,
            securityContext: {
              runAsNonRoot: true,
              runAsUser: UID,
              runAsGroup: UID,
              seccompProfile: { type: "RuntimeDefault" },
            },
            // kubelet creates a missing hostPath as root, which the service
            // cannot write; this hands it over, with only the ownership
            // capabilities.
            initContainers: [
              {
                name: "state",
                image: VERSIONS.alpine,
                command: ["sh", "-c", `chown ${UID}:${UID} /data && chmod 700 /data`],
                securityContext: {
                  runAsUser: 0,
                  runAsNonRoot: false,
                  allowPrivilegeEscalation: false,
                  readOnlyRootFilesystem: true,
                  capabilities: { drop: ["ALL"], add: ["CHOWN", "FOWNER"] },
                },
                resources: { requests: { cpu: "5m", memory: "8Mi" }, limits: { memory: "32Mi" } },
                volumeMounts: [{ name: "state", mountPath: "/data" }],
              },
            ],
            containers: [
              {
                name: NAME,
                image: VERSIONS.dither,
                imagePullPolicy: "IfNotPresent",
                ports: [
                  { name: "http", containerPort: PORT },
                  { name: "metrics", containerPort: METRICS_PORT },
                  { name: "work", containerPort: WORK_PORT },
                  ...(args.cameras ? cameraPorts(args.cameras.address) : []),
                ],
                env: [
                  ...environment(args),
                  { name: "WORKER_TOKEN", ...secretRef("worker-token") },
                  { name: "SIGNING_KEY", ...secretRef("signing-key") },
                  { name: "AWS_ACCESS_KEY_ID", ...secretRef("s3-access-key-id") },
                  { name: "AWS_SECRET_ACCESS_KEY", ...secretRef("s3-secret-access-key") },
                ],
                readinessProbe: { httpGet: { path: "/healthz", port: "http" }, periodSeconds: 10 },
                livenessProbe: {
                  httpGet: { path: "/healthz", port: "http" },
                  initialDelaySeconds: 10,
                  periodSeconds: 30,
                },
                // The web process decodes nothing: its memory is the image
                // cache (256 MiB by default) and requests.
                resources: {
                  limits: args.limits ?? { cpu: "1", memory: "512Mi" },
                  requests: args.requests ?? { cpu: "10m", memory: "64Mi" },
                },
                securityContext: {
                  allowPrivilegeEscalation: false,
                  readOnlyRootFilesystem: true,
                  capabilities: { drop: ["ALL"] },
                },
                volumeMounts: [{ name: "state", mountPath: "/data" }],
              },
            ],
            volumes: [{ name: "state", hostPath: { path: state, type: "DirectoryOrCreate" } }],
          },
        },
      },
    },
    { ...options, dependsOn: [secret], deleteBeforeReplace: true },
  );

  // Named for what the ingress derives from the route prefix.
  new k8s.core.v1.Service(
    `${NAME}-service`,
    {
      metadata: { name: `${NAME}-service`, namespace },
      spec: { selector: labels, ports: [{ port: 80, targetPort: PORT }] },
    },
    options,
  );

  // No ingress rule: Traefik reaches it, and an ingress policy that also
  // drops the kubelet's probes gets the pod killed for failing readiness.
  new k8s.networking.v1.NetworkPolicy(
    `${NAME}-netpol`,
    {
      metadata: { name: NAME, namespace },
      spec: { podSelector: { matchLabels: labels }, policyTypes: ["Egress"], egress: egress(args) },
    },
    options,
  );

  // The worker API, for workers on any node: never through the ingress.
  const work = new k8s.core.v1.Service(
    `${NAME}-work`,
    {
      metadata: { name: `${NAME}-work`, namespace },
      spec: { selector: labels, ports: [{ name: "work", port: WORK_PORT, targetPort: WORK_PORT }] },
    },
    options,
  );

  if (args.cameras) {
    new k8s.core.v1.Service(
      `${NAME}-cameras`,
      {
        metadata: { name: `${NAME}-cameras`, namespace },
        spec: { selector: labels, ports: [{ name: "https", port: 443, targetPort: CAMERA_PORT }] },
      },
      options,
    );
  }

  const hosts = [...new Set([args.hostname, args.publicHostname ?? args.hostname])];
  return {
    routes: hosts.map((hostname) => ({ service: NAME, hostname })),
    deployment,
    /** Where workers reach the worker API: give it to `createDitherWorker`. */
    queue: pulumi.interpolate`http://${work.metadata.name}.${namespace}.svc.cluster.local:${WORK_PORT}`,
  } satisfies Deployed & Record<string, unknown>;
}

/**
 * A worker: makes uploads into images and videos, pulling from dither's queue
 * over the worker API alongside any other workers, wherever it runs. It
 * holds only the API's token, reaches only the cluster's resolver and the
 * API, and keeps an upload and what it makes of it on a scratch disk.
 */
export function createDitherWorker(
  provider: k8s.Provider,
  namespace: pulumi.Input<string>,
  args: DitherWorkerArgs,
) {
  const options = { provider };
  const name = `${WORKER}-${args.name}`;
  const labels = { app: WORKER, worker: args.name };
  const secret = new k8s.core.v1.Secret(
    name,
    { metadata: { name, namespace }, stringData: { token: pulumi.output(args.token) } },
    options,
  );
  const deployment = new k8s.apps.v1.Deployment(
    name,
    {
      metadata: { name, namespace, labels },
      spec: {
        replicas: args.replicas ?? 1,
        selector: { matchLabels: labels },
        template: {
          metadata: { labels },
          spec: {
            ...(args.node && { nodeSelector: { "kubernetes.io/hostname": args.node } }),
            automountServiceAccountToken: false,
            enableServiceLinks: false,
            // Stopping gives its claims back for another worker to take up.
            terminationGracePeriodSeconds: 30,
            securityContext: {
              runAsNonRoot: true,
              runAsUser: UID,
              runAsGroup: UID,
              fsGroup: UID,
              seccompProfile: { type: "RuntimeDefault" },
            },
            containers: [
              {
                name: "worker",
                image: VERSIONS.dither,
                imagePullPolicy: "IfNotPresent",
                args: ["worker"],
                env: [
                  ...workerEnvironment(args),
                  { name: "WORKER_TOKEN", valueFrom: { secretKeyRef: { name, key: "token" } } },
                ],
                resources: {
                  // A conversion takes about 1.5 GB at 4K, 2 GB from an 8K
                  // source, beside the pictures' PROCESS_MEMORY_BYTES.
                  limits: args.limits ?? { cpu: "2", memory: "4Gi" },
                  requests: args.requests ?? { cpu: "10m", memory: "64Mi" },
                },
                securityContext: {
                  allowPrivilegeEscalation: false,
                  readOnlyRootFilesystem: true,
                  capabilities: { drop: ["ALL"] },
                },
                volumeMounts: [{ name: "scratch", mountPath: "/data" }],
              },
            ],
            volumes: [{ name: "scratch", emptyDir: { sizeLimit: args.scratch ?? "16Gi" } }],
          },
        },
      },
    },
    { ...options, dependsOn: [secret] },
  );

  // A pod selector alone matches pods in this namespace only.
  const dither = {
    podSelector: { matchLabels: { app: NAME } },
    ...(args.ditherNamespace
      ? { namespaceSelector: { matchLabels: { "kubernetes.io/metadata.name": args.ditherNamespace } } }
      : {}),
  };
  new k8s.networking.v1.NetworkPolicy(
    name,
    {
      metadata: { name, namespace },
      spec: {
        podSelector: { matchLabels: labels },
        policyTypes: ["Ingress", "Egress"],
        ingress: [],
        egress: [
          {
            to: [{ namespaceSelector: { matchLabels: { "kubernetes.io/metadata.name": "kube-system" } } }],
            ports: [
              { protocol: "UDP", port: 53 },
              { protocol: "TCP", port: 53 },
            ],
          },
          { to: [dither], ports: [{ protocol: "TCP", port: WORK_PORT }] },
          ...(args.store
            ? [
                {
                  to: [
                    {
                      podSelector: { matchLabels: args.store.podLabels },
                      ...(args.store.namespace
                        ? { namespaceSelector: { matchLabels: { "kubernetes.io/metadata.name": args.store.namespace } } }
                        : {}),
                    },
                  ],
                  ports: [{ protocol: "TCP", port: args.store.port }],
                },
              ]
            : []),
          // A bucket outside the cluster (R2, Hetzner), when asked for: over
          // HTTPS. Without it, a worker sends through dither.
          ...(args.externalBucket
            ? [{ to: [{ ipBlock: { cidr: "0.0.0.0/0", except: PRIVATE } }], ports: [{ protocol: "TCP", port: 443 }] }]
            : []),
        ],
      },
    },
    options,
  );
  return { deployment };
}
