#!/usr/bin/env bash
# Checks who learns whose IP address, with every machine in a network
# namespace of its own. One user reaches a far server through their home
# server; another is on the far server directly. Needs no root, but a kernel
# that allows user namespaces.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-} != inside ]]; then
    cargo build -q -p beamspeak-server -p beamspeak-native --bins --examples
    exec unshare -rn "$0" inside
fi

logs=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null || true; wait 2>/dev/null || true; rm -rf "$logs"' EXIT
HOME_SERVER=1 FAR_SERVER=2 GUEST=3 LOCAL=4
ip link set lo up
ip link add br0 type bridge
ip link set br0 up
machines=()
for n in 1 2 3 4; do
    unshare -n sleep 60 &
    machines[n]=$!
    sleep 0.3
    ip link add "v$n" type veth peer name eth0 netns "${machines[n]}"
    ip link set "v$n" master br0 up
    nsenter -t "${machines[n]}" -n sh -c "ip link set lo up; ip addr add 10.9.0.$n/24 dev eth0
        ip link set eth0 up; ip route add default via 10.9.0.254"
done
sleep 1
on() { local n=$1; shift; exec nsenter -t "${machines[n]}" -n "$@"; }
# Everyone a machine has exchanged packets with. The router does not exist.
contacts() {
    nsenter -t "${machines[$1]}" -n ip neigh | awk '/lladdr/ { print $1 }' | grep -v '\.254$' |
        sort | xargs
}

export SSL_CERT_FILE="$logs/ca.pem"
openssl req -new -x509 -days 1 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj '/CN=BeamSpeak test CA' -addext 'basicConstraints=critical,CA:TRUE' \
    -keyout "$logs/ca.key" -out "$SSL_CERT_FILE"
for n in $HOME_SERVER $FAR_SERVER; do
    ip=10.9.0.$n
    openssl req -new -x509 -days 1 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
        -CA "$SSL_CERT_FILE" -CAkey "$logs/ca.key" -subj "/CN=$ip" \
        -addext "subjectAltName=IP:$ip" -addext 'basicConstraints=critical,CA:FALSE' \
        -keyout "$logs/$n.key" -out "$logs/$n.pem"
    (on "$n" python3 scripts/test-proxy.py "$ip" "$logs/$n.pem" "$logs/$n.key" >"$logs/proxy$n" 2>&1) &
done

home=wss://10.9.0.1:8443
far=wss://10.9.0.2:8443
(on $FAR_SERVER target/debug/beamspeak-server 127.0.0.1:8080 --public-url "$far" \
    --voice-address 10.9.0.2 >"$logs/far" 2>&1) &
(on $HOME_SERVER target/debug/beamspeak-server 127.0.0.1:8080 --public-url "$home" \
    --voice-address 10.9.0.1 --gateway-to "$far" >"$logs/home" 2>&1) &
sleep 1
(on $GUEST target/debug/examples/probe "$home" --open "$far" --hz 440 --seconds 10 >"$logs/guest" 2>&1) &
(on $LOCAL target/debug/examples/probe $far --hz 1000 --seconds 10 >"$logs/local" 2>&1) &
sleep 9

expect() {
    echo "$1: $2"
    [[ $2 == "$3" ]] || { echo "expected $3" >&2; tail -n 5 "$logs"/{home,far,guest,local,proxy*} >&2; exit 1; }
}
expect "the guest contacted" "$(contacts $GUEST)" "10.9.0.1"
expect "the far server contacted" "$(contacts $FAR_SERVER)" "10.9.0.1 10.9.0.4"
expect "its other user contacted" "$(contacts $LOCAL)" "10.9.0.2"
grep -Eq "heard hz=(99[0-9]|100[0-9])\." "$logs/guest" || { echo "the guest hears nothing" >&2; exit 1; }
grep -Eq "heard hz=4(3[5-9]|4[0-5])\." "$logs/local" || { echo "the guest is not heard" >&2; exit 1; }
echo PASS
