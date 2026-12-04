#!/bin/bash
# Real clients through Yulius's egress proxy (SPEC-693 Evidence). $1 = the probe dir that
# `YULIUS_ROTATION_PROBE_DIR=<dir> scripts/cargo test -p yulius-egress --test rotation \
#   serve_for_real_clients -- --ignored` fills and serves; interrupt it once this script ends.
# Go, Java and Bun run in the golang:1.25, eclipse-temurin:25-jdk and oven/bun:1 images.
# HOST_ONLY=1 skips the containers. Unset the sandbox's own proxy variables (done below).
D=$1; cd "$D" || exit 2
URL=https://api.rotation.example/v1/me
cat > Get.java <<'J'
import java.net.*; import java.net.http.*;
public class Get { public static void main(String[] a) throws Exception {
  String[] hp = a[1].split(":");
  Authenticator auth = new Authenticator() { protected PasswordAuthentication getPasswordAuthentication() {
    return new PasswordAuthentication(a[2], "run-token".toCharArray()); } };
  var c = HttpClient.newBuilder().proxy(ProxySelector.of(new InetSocketAddress(hp[0], Integer.parseInt(hp[1])))).authenticator(auth).build();
  try { System.out.println(c.send(HttpRequest.newBuilder(URI.create(a[0])).build(), HttpResponse.BodyHandlers.ofString()).body()); }
  catch (Exception e) { System.out.println("FAIL " + e); } } }
J
cat > get.go <<'G'
package main
import ("fmt";"io";"net/http";"os")
func main(){ r,err:=http.Get(os.Args[1]); if err!=nil {fmt.Println("FAIL",err); return}; b,_:=io.ReadAll(r.Body); fmt.Println(string(b)) }
G
echo 'try { console.log(await (await fetch(process.argv[2])).text()); } catch (e) { console.log("FAIL", e.cause?.code || e.code || e.message); }' > get.mjs
cp get.mjs get-bun.js
for proxy in before after; do for run in old new; do
  P=$(cat $proxy-proxy); U=$(cat $run-user); B=$D/$run-bundle.pem; X=http://$U:run-token@$P
  # A new run never meets a proxy older than its launch except after a rollback; an old run meets both.
  r() { "$@" 2>&1 | tail -1; }
  echo "[$proxy proxy, $run run] curl: $(r env -u NO_PROXY -u no_proxy -u https_proxy -u http_proxy -u HTTP_PROXY -u ALL_PROXY -u all_proxy HTTPS_PROXY=$X curl -sS --cacert $B $URL)"
  echo "[$proxy proxy, $run run] git: $(env -u NO_PROXY -u no_proxy -u https_proxy -u http_proxy -u HTTP_PROXY -u ALL_PROXY -u all_proxy HTTPS_PROXY=$X GIT_SSL_CAINFO=$B git ls-remote $URL >/dev/null 2>git.err && echo "ok (ls-remote ended 0)" || tail -1 git.err)"
  echo "[$proxy proxy, $run run] python: $(r env -u NO_PROXY -u no_proxy -u https_proxy -u http_proxy -u HTTP_PROXY -u ALL_PROXY -u all_proxy HTTPS_PROXY=$X SSL_CERT_FILE=$B python3 -I -c "import urllib.request;print(urllib.request.urlopen('$URL').read().decode())")"
  echo "[$proxy proxy, $run run] node: $(r env -u NO_PROXY -u no_proxy -u https_proxy -u http_proxy -u HTTP_PROXY -u ALL_PROXY -u all_proxy HTTPS_PROXY=$X NODE_USE_ENV_PROXY=1 NODE_EXTRA_CA_CERTS=$B node get.mjs $URL)"
  echo "[$proxy proxy, $run run] leaf: $(openssl s_client -proxy $P -proxy_user $U -proxy_pass pass:run-token -connect api.rotation.example:443 -servername api.rotation.example -CAfile $B -verify_return_error </dev/null 2>/dev/null | grep -E "Peer signature type|Verify return code|Server public key" | tr '\n' ' ')"
  [ -n "$HOST_ONLY" ] && continue
  echo "[$proxy proxy, $run run] go: $(r docker run --rm --network host -v $D:/p -w /p -e HTTPS_PROXY=$X -e SSL_CERT_FILE=/p/$run-bundle.pem golang:1.25 go run get.go $URL)"
  echo "[$proxy proxy, $run run] java: $(r docker run --rm --network host -v $D:/p -w /tmp eclipse-temurin:25-jdk bash -c "keytool -importcert -noprompt -alias a -file /p/$run-bundle.pem -keystore ts.jks -storepass changeit >/dev/null 2>&1; [ $run = new ] && awk '/BEGIN/{n++} n==2' /p/$run-bundle.pem > b.pem && keytool -importcert -noprompt -alias b -file b.pem -keystore ts.jks -storepass changeit >/dev/null 2>&1; java -Djavax.net.ssl.trustStore=ts.jks -Djavax.net.ssl.trustStorePassword=changeit -Djdk.http.auth.tunneling.disabledSchemes= /p/Get.java $URL $P $U")"
  echo "[$proxy proxy, $run run] bun: $(r docker run --rm --network host -v $D:/p -w /p -e HTTPS_PROXY=$X -e NODE_EXTRA_CA_CERTS=/p/$run-bundle.pem oven/bun:1 bun get-bun.js $URL)"
done; done
