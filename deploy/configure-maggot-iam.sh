#!/usr/bin/env bash
set -euo pipefail
umask 077

deployment=/opt/maggot-drop
realm=maggot-iam
client=maggot-drop-web
origin=https://maggot.shitpool.click
issuer=https://iam.shitpool.click/identity/realms/$realm
callback=$origin/api/auth/callback
env_file=$deployment/.env

exec 9>/run/lock/maggotdrop-deploy.lock
flock -w 90 9
keycloak=$(docker ps -q --filter label=com.docker.compose.project=maggot-iam \
    --filter label=com.docker.compose.service=keycloak)
[[ -f $env_file && -n $keycloak && $keycloak != *$'\n'* ]]
config=$(docker exec "$keycloak" mktemp /tmp/maggot-drop-kcadm.XXXXXX)
staged=$(mktemp "$deployment/.oidc-env.XXXXXX")
cleanup() {
    rm -f -- "$staged"
    docker exec "$keycloak" rm -f -- "$config"
}
trap cleanup EXIT

admin() {
    docker exec -e JAVA_OPTS='-Xms16m -Xmx96m -XX:ActiveProcessorCount=1' "$keycloak" \
        /opt/keycloak/bin/kcadm.sh "$@" --config "$config"
}

docker exec -e JAVA_OPTS='-Xms16m -Xmx96m -XX:ActiveProcessorCount=1' "$keycloak" sh -ec '
    /opt/keycloak/bin/kcadm.sh config credentials --config "$1" \
        --server http://127.0.0.1:8080/identity --realm master \
        --user "$KC_BOOTSTRAP_ADMIN_USERNAME" --password "$KC_BOOTSTRAP_ADMIN_PASSWORD"
' _ "$config"

clients=$(admin get clients -r "$realm" -q "clientId=$client")
id=$(jq -r --arg client "$client" '.[] | select(.clientId == $client) | .id' <<< "$clients")
if [[ -z $id ]]; then
    admin create clients -r "$realm" \
        -s "clientId=$client" -s 'name=MaggotDrop' -s protocol=openid-connect \
        -s enabled=true -s publicClient=false -s clientAuthenticatorType=client-secret \
        -s standardFlowEnabled=true -s implicitFlowEnabled=false \
        -s directAccessGrantsEnabled=false -s serviceAccountsEnabled=false \
        -s "redirectUris=[\"$callback\"]" \
        -s 'attributes={"pkce.code.challenge.method":"S256"}'
    id=$(admin get clients -r "$realm" -q "clientId=$client" |
        jq -er --arg client "$client" '.[] | select(.clientId == $client) | .id')
else
    jq -e --arg callback "$callback" --arg id "$id" '
        any(.[]; .id == $id and .enabled and .standardFlowEnabled and (.publicClient | not)
          and (.directAccessGrantsEnabled | not) and (.implicitFlowEnabled | not)
          and (.serviceAccountsEnabled | not) and .clientAuthenticatorType == "client-secret"
          and .redirectUris == [$callback] and .attributes["pkce.code.challenge.method"] == "S256")
    ' <<< "$clients" >/dev/null
fi

secret=$(admin get "clients/$id/client-secret" -r "$realm" | jq -er '.value')
[[ $secret =~ ^[A-Za-z0-9_-]{16,}$ ]]
awk '!/^MAGGOTDROP_(OIDC_ISSUER|OIDC_CLIENT_ID|OIDC_CLIENT_SECRET|WEB_ORIGIN)=/' "$env_file" > "$staged"
printf 'MAGGOTDROP_OIDC_ISSUER=%s\nMAGGOTDROP_OIDC_CLIENT_ID=%s\nMAGGOTDROP_OIDC_CLIENT_SECRET=%s\nMAGGOTDROP_WEB_ORIGIN=%s\n' \
    "$issuer" "$client" "$secret" "$origin" >> "$staged"
chown --reference="$env_file" "$staged"
mv -fT -- "$staged" "$env_file"
printf 'Configured %s for %s\n' "$client" "$origin"
