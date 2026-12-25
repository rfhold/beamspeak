import * as cloudflare from "@pulumi/cloudflare";
import * as command from "@pulumi/command";
import * as hcloud from "@pulumi/hcloud";
import * as pulumi from "@pulumi/pulumi";
import * as tls from "@pulumi/tls";
import { existsSync } from "node:fs";
import { resolve } from "node:path";

const config = new pulumi.Config();
const domain = config.require("domain");
const zoneId = config.require("zoneId");
const location = config.require("location");
// Account ids. Without any, each server prints an owner link in its log.
const owners = config.getSecretObject<string[]>("owners") ?? pulumi.output<string[]>([]);
// Spun down, only the address, the keys and the DNS records stay.
const running = config.getBoolean("running") ?? true;
// Public SSH keys that may fetch backups and nothing else.
const backupKeys = config.getObject<string[]>("backupKeys") ?? [];
// What a new machine begins with: a backup, or "none". See scripts/spin.sh.
const restore = process.env.BEAMSPEAK_RESTORE;
const adminCidrs = config.requireSecretObject<string[]>("adminCidrs");

// From `just package debian`.
const packageFile = resolve(__dirname, "../../target/packages", config.require("serverPackage"));
if (!existsSync(packageFile)) throw new Error(`Missing ${packageFile}; run just package debian`);
const serverPackage = new pulumi.asset.FileAsset(packageFile);

interface Site { name: string; url: string; rooms: string[] }

interface Server {
  name: string;
  /** Behind Caddy, and for voice on the public address. The next one is for voice to other servers. */
  port: number;
  /** The tower it starts with. Its owner rearranges it from the 3D client. */
  tower: { left?: Site; right?: Site }[];
  flags: string[];
}

const labels = { managed_by: "pulumi", component: "beamspeak" };
const everyone = ["0.0.0.0/0"];
const url = (name: string) => `wss://${name}.${domain}`;
const accountsHost = `id.${domain}`;
const accountsPort = 8070;

const site = (name: string, title: string): Site => ({ name: title, url: url(name), rooms: ["general", "music"] });
const servers: Server[] = [
  {
    name: "private",
    port: 8080,
    // Members reach the others through this one, if invited there too. Never
    // the other way around: the server in between can act as its users.
    tower: [
      { left: site("private", "Private"), right: site("public", "Public") },
      { left: site("thinktank", "Think Tank") },
    ],
    flags: [],
  },
  {
    name: "public",
    port: 8090,
    tower: [{ left: site("public", "Public") }],
    flags: ["--max-clients=100"],
  },
  {
    name: "thinktank",
    port: 8100,
    tower: [{ left: site("thinktank", "Think Tank") }],
    flags: [],
  },
];

// Signs the passes with which users of the account service log in to the
// servers. Whoever has it can be anyone.
const issuer = new tls.PrivateKey("issuer", { algorithm: "ED25519" }, { protect: true });
// The key itself is at the end of both formats.
const rawKey = (pem: string) =>
  Buffer.from(pem.replace(/-----[^-]+-----/g, ""), "base64").subarray(-32).toString("hex");

const adminKey = new tls.PrivateKey("admin", { algorithm: "ED25519" });
const sshKey = new hcloud.SshKey("beamspeak-deploy", { publicKey: adminKey.publicKeyOpenssh, labels });

const inbound = (protocol: string, port: string | undefined, sourceIps: pulumi.Input<string[]>, description: string) =>
  ({ direction: "in", protocol, port, sourceIps, description });
const firewall = new hcloud.Firewall("beamspeak", {
  labels,
  rules: [
    inbound("tcp", "22", adminCidrs, "Administrative SSH"),
    inbound("tcp", "80", everyone, "Certificates and redirects"),
    inbound("tcp", "443", everyone, "Browser client and connections"),
    // Caddy tells browsers to use HTTP/3, and they stall if that is blocked.
    inbound("udp", "443", everyone, "HTTP/3"),
    ...servers.flatMap(it => ["udp", "tcp"].map(protocol =>
      inbound(protocol, `${it.port}-${it.port + 1}`, everyone, `Voice for ${it.name}`))),
    inbound("icmp", undefined, everyone, "ICMP"),
  ],
}, { additionalSecretOutputs: ["rules"] });

const ip = new hcloud.PrimaryIp("beamspeak", { type: "ipv4", location, autoDelete: false, labels });
// Made here, so that the first connection can already be verified.
const hostKey = new tls.PrivateKey("host", { algorithm: "ED25519" });
const machine = running ? new hcloud.Server("beamspeak", {
  name: "beamspeak",
  location, labels,
  serverType: config.require("serverType"),
  image: "debian-13",
  sshKeys: [sshKey.id, ...(config.getObject<string[]>("sshKeys") ?? [])],
  userData: pulumi.jsonStringify({
    ssh_deletekeys: true,
    ssh_keys: { ed25519_private: hostKey.privateKeyOpenssh, ed25519_public: hostKey.publicKeyOpenssh },
    ssh_pwauth: false,
    package_update: true,
    packages: ["caddy", "unattended-upgrades"],
  }).apply(json => `#cloud-config\n${json}`),
  publicNets: [{ ipv4Enabled: true, ipv4: ip.id.apply(Number), ipv6Enabled: false }],
  firewallIds: [firewall.id.apply(Number)],
  shutdownBeforeDeletion: true,
}, { additionalSecretOutputs: ["userData"], deleteBeforeReplace: true, ignoreChanges: ["sshKeys"],
  // Replacing it would lose what is stored there.
  protect: true,
}) : undefined;

// Voice goes straight to this address, so Cloudflare must not be in between.
const records = [...servers.map(it => it.name), "id"].map(name => new cloudflare.DnsRecord(name, {
  zoneId, name: `${name}.${domain}`, type: "A", content: ip.ipAddress, ttl: 300, proxied: false,
}));

const serverFlags = (server: Server) => [
  `127.0.0.1:${server.port}`, `--public-url=${url(server.name)}`,
  `--accounts=https://${accountsHost}`, `--trust-gateway=${url("private")}`,
  `--store=/var/lib/beamspeak/${server.name}/store.sqlite`,
  // Only people with an invite may enter. Both files matter only until there is a store.
  `--members=/var/lib/beamspeak/${server.name}/members`,
  `--tower=/var/lib/beamspeak/${server.name}/tower.json`, ...server.flags,
];
const ownerFlags = owners.apply(it => it.map(owner => ` --owner=${owner}`).join(""));
const accountsFlags = [
  `127.0.0.1:${accountsPort}`, `--url=https://${accountsHost}`, `--domain=${domain}`,
  ...servers.map(it => `--server=${url(it.name)}`),
];
const caddyfile = servers.map(({ name, port }) => `${name}.${domain} {
	@socket {
		header Connection *Upgrade*
		header Upgrade websocket
	}
	reverse_proxy @socket 127.0.0.1:${port}
	root * /usr/share/beamspeak/web
	header Cache-Control no-cache
	file_server {
		precompressed gzip
	}
}
`).join("") + `${accountsHost} {
	reverse_proxy 127.0.0.1:${accountsPort}
}
`;

const file = (path: string, content: pulumi.Input<string>) =>
  pulumi.interpolate`cat >${path} <<'END'\n${content}\nEND\n`;
const files = pulumi.all([
  ...servers.flatMap(it => [
    file(`/etc/beamspeak/${it.name}.env`,
      pulumi.interpolate`BEAMSPEAK_ARGS=${serverFlags(it).join(" ")}${ownerFlags} --trust-issuer=${issuer.publicKeyPem.apply(rawKey)}`),
    file(`/etc/beamspeak/${it.name}.tower.json`, JSON.stringify({ floors: it.tower }, null, 2)),
  ]),
  file("/etc/beamspeak/stores", [
    ...servers.map(it => `${it.name} /var/lib/beamspeak/${it.name}/store.sqlite`),
    "accounts /var/lib/beamspeak-accounts/accounts.sqlite",
  ].join("\n")),
  // Beside the file that the machine is made with.
  file("/root/.ssh/authorized_keys2",
    backupKeys.map(key => `restrict,command="beamspeak-backup save" ${key}`).join("\n")),
  file("/etc/beamspeak/accounts.env", `BEAMSPEAK_ACCOUNTS_ARGS=${accountsFlags.join(" ")}`),
  file("/etc/beamspeak/issuer.key", issuer.privateKeyPemPkcs8.apply(rawKey)),
  file("/etc/caddy/Caddyfile", caddyfile),
]).apply(files => files.join(""));

const units = ["beamspeak-accounts", ...servers.map(it => `beamspeak-server@${it.name}`)].join(" ");
const script = pulumi.interpolate`set -eu
umask 022
cloud-init status --wait >/dev/null || true
command -v caddy >/dev/null
install -d /etc/beamspeak
install -m 600 /dev/null /etc/beamspeak/issuer.key
${files}export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --reinstall --allow-downgrades /root/beamspeak-server.deb >/dev/null
if [ ! -e /var/lib/beamspeak ] && [ ! -e /var/lib/beamspeak-accounts ]; then
  if [ -e /root/restore.tar ]; then
    beamspeak-backup restore </root/restore.tar || { rm -rf /var/lib/beamspeak /var/lib/beamspeak-accounts; exit 1; }
  elif [ "${restore === "none" ? "none" : ""}" != none ]; then
    echo "This machine has no data. Use scripts/spin.sh up BACKUP, or none to begin anew." >&2
    exit 1
  fi
fi
rm -f /root/restore.tar
systemctl daemon-reload
systemctl enable -q ${units}
systemctl restart ${units}
systemctl reload-or-restart caddy
sleep 3
# Asked about several, it is content with one.
for unit in ${units} caddy; do
  systemctl is-active -q $unit || { journalctl --no-pager -n 20 -u $unit; exit 1; }
done
`;

const connection = {
  host: ip.ipAddress, user: "root", privateKey: adminKey.privateKeyOpenssh,
  hostKey: hostKey.publicKeyOpenssh, dialErrorLimit: 60,
};
if (machine) {
  const copy = (name: string, source: pulumi.asset.FileAsset, remotePath: string) =>
    new command.remote.CopyToRemote(name, { connection, source, remotePath, triggers: [machine.id] }, { dependsOn: machine });
  const copies = [copy("package", serverPackage, "/root/beamspeak-server.deb")];
  if (restore && restore !== "none") {
    copies.push(copy("restore", new pulumi.asset.FileAsset(resolve(restore)), "/root/restore.tar"));
  }
  new command.remote.Command("install", {
    connection, create: script, update: script, triggers: [machine.id, serverPackage], addPreviousOutputInEnv: false,
  }, { dependsOn: [...copies, ...records] });
}

export const ipv4 = ip.ipAddress;
export const urls = [...servers.map(it => it.name), "id"].map(name => `https://${name}.${domain}`);
export const deployKey = adminKey.privateKeyOpenssh;
export const hostPublicKey = hostKey.publicKeyOpenssh;
