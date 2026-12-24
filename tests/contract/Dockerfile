# The fake NAS the contract tests run in: Node for the tests, openssl for the
# test certificates, iproute2 for the second network namespace, acl for shared
# folders with advanced permissions.
FROM node:22-alpine@sha256:83d923b3c7447fd998cbada9d918d67f64efc7375a104f4ce681f0e8cd496400
RUN apk add --no-cache acl openssl iproute2-minimal
