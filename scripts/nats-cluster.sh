# To be sourced. Starts three NATS servers on this machine as one cluster, and
# sets NATS_URLS and the array nats_pids. Uses nats-server from the PATH, or
# else takes it from the official container image.
nats_folder=$(mktemp -d)
nats_bin=$(command -v nats-server || echo target/nats-server)
if [[ ! -x $nats_bin ]]; then
    mkdir -p target
    container=$(docker create nats:2-alpine)
    docker cp -q "$container:/usr/local/bin/nats-server" "$nats_bin"
    docker rm "$container" >/dev/null
fi
nats_pids=()
start_nats() {
    local n=$1
    cat >"$nats_folder/$n.conf" <<END
server_name: n$n
listen: 127.0.0.1:1422$n
http: 127.0.0.1:1822$n
jetstream { store_dir: "$nats_folder/$n", sync_interval: always }
cluster {
    name: test, listen: 127.0.0.1:1622$n, no_advertise: true
    routes: [nats://127.0.0.1:16221, nats://127.0.0.1:16222, nats://127.0.0.1:16223]
}
END
    "$nats_bin" -c "$nats_folder/$n.conf" >>"$nats_folder/$n.log" 2>&1 &
    nats_pids[n]=$!
}
stop_nats() {
    kill -9 "${nats_pids[@]}" 2>/dev/null || true
    wait "${nats_pids[@]}" 2>/dev/null || true
    rm -rf "$nats_folder"
}
nats_ready() {
    local n
    for n in 1 2 3; do
        curl -fsS "http://127.0.0.1:1822$n/healthz" 2>/dev/null | grep -q '"ok"' || return 1
    done
}
for n in 1 2 3; do start_nats $n; done
for ((tries = 0; ; tries++)); do
    nats_ready && break
    if ((tries == 80)); then
        tail -n 20 "$nats_folder"/*.log
        stop_nats
        exit 1
    fi
    sleep 0.5
done
NATS_URLS=nats://127.0.0.1:14221,nats://127.0.0.1:14222,nats://127.0.0.1:14223
