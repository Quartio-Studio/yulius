#!/bin/bash
# Makes a CA + leaf for localhost with algorithm $1 (mldsa65 | p384 | p256) in dir $1/.
set -e
alg=$1; MD=; [ $1 = p384 ] && MD=-sha384; mkdir -p $alg; cd $alg
case $alg in
  mldsa65) gen() { openssl genpkey -algorithm ML-DSA-65 -out $1; } ;;
  p384) gen() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -out $1; } ;;
  p256) gen() { openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out $1; } ;;
esac
gen ca.key; gen leaf.key
openssl req -x509 -new -key ca.key -subj "/CN=probe $alg CA" -days 3 $MD -out ca.pem \
  -addext basicConstraints=critical,CA:TRUE,pathlen:0 -addext keyUsage=critical,keyCertSign,cRLSign,digitalSignature 2>/dev/null
openssl req -new -key leaf.key -subj "/CN=localhost" -out leaf.csr 2>/dev/null
printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\nkeyUsage=critical,digitalSignature\n' > ext
openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 $MD -out leaf.pem -extfile ext 2>/dev/null
cat leaf.pem ca.pem > chain.pem
