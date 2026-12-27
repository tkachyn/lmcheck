const LOCAL_HOSTS = [
  /^(.+\.)?localhost$/,
  /\.local$/,
  /^(0\.0\.0\.0|127\.\d+\.\d+\.\d+)$/,
  /^(10\.\d+|192\.168|172\.(1[6-9]|2\d|3[01]))\.\d+\.\d+$/,
  /^\[(::1?|f[cd][0-9a-f]{2}:.*|fe[89ab][0-9a-f]:.*)\]$/,
];

/** Whether the address is on this computer or in a private network. */
export function isLocal(address: string): boolean {
  if (!URL.canParse(address)) return false;
  const { protocol, hostname } = new URL(address);
  return /^https?:$/.test(protocol) && LOCAL_HOSTS.some((pattern) => pattern.test(hostname));
}
