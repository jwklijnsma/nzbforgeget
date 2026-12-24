# Single sign-on

nzbforgeget can sign people in with authentik, Keycloak or any other OpenID Connect provider. It is off
until `NZBFORGEGET_OIDC_ISSUER` is set.

## What changes when it is on

| | Without single sign-on | With single sign-on |
|---|---|---|
| **Web page** | Sign in with an API key | Sign in at the provider. The API-key box is gone, and the server refuses API keys on the web page (`/web`), unless `NZBFORGEGET_LOCAL_LOGIN=1`. |
| **Sonarr, Radarr, Prowlarr** | User name and API key | The same. `/jsonrpc` keeps working on API keys. |
| **Download links** (`/d/...`) | Work without signing in | The same |
| **Users** | Made with `create-user` | Made on the first login |

## Set it up

At the provider, make an OpenID Connect client (confidential, authorization code) with the redirect address
`https://<your address>/auth/callback`, and the scopes `openid profile email`. For admins by group, the
provider must put a `groups` claim in the ID token.

| Variable | Default | Meaning |
|---|---|---|
| `NZBFORGEGET_OIDC_ISSUER` | – | Issuer address, e.g. `https://auth.example.com/application/o/nzbforgeget/`. Single sign-on is off while this is empty. |
| `NZBFORGEGET_OIDC_CLIENT_ID` | – | Client ID. Required. |
| `NZBFORGEGET_OIDC_CLIENT_SECRET` | – | Client secret. Required, or use the file variant. |
| `NZBFORGEGET_OIDC_CLIENT_SECRET_FILE` | – | A file that holds the client secret. |
| `NZBFORGEGET_PUBLIC_URL` | – | The address people open, e.g. `https://get.example.com`. Required. |
| `NZBFORGEGET_OIDC_ALLOWED_GROUPS` | everyone | Comma-separated groups that may sign in. |
| `NZBFORGEGET_OIDC_ADMIN_GROUPS` | – | Comma-separated groups whose members are admins. When set, a user gains and loses admin with the group at every login. |
| `NZBFORGEGET_OIDC_SESSION_HOURS` | `12` | How long a login lasts. |
| `NZBFORGEGET_LOCAL_LOGIN` | off | `1` puts the API-key box back on the sign-in page, under the single sign-on button, and lets `/web` take API keys again. For people without an account at the provider, such as a guest made with `nzbforgeget create-user guest`. Every user with an API key can then sign in this way, the first admin too. |

If the issuer is set but a required value is missing, signing in fails with a message in the log; the page
does not fall back to API keys.

## How users are linked

- A login makes a user named after `preferred_username` (then `email`, then `sub`).
- A login **never becomes a user that was made with an API key**. If `admin`, `sonarr` or another such name
  also exists at the provider, that login is refused. So an account at the provider cannot take over the
  download client of Sonarr or the first admin.
- A user made by a login has no usable API key. To let that person add nzbforgeget to their own Sonarr, give
  them one with `nzbforgeget rotate-key <name>`.
- Without `NZBFORGEGET_OIDC_ADMIN_GROUPS` nobody who signs in is an admin, and the Admin page is out of
  reach from the browser.

## Details

Authorization code flow with PKCE, `state` and `nonce`. The session is a random value in an `HttpOnly`,
`SameSite=Lax` cookie (`Secure` on https); the server keeps a hash of it. Requests of the web page carry an
extra header that other sites cannot add, so a signed-in browser cannot be made to act from another site.
`/auth/logout` ends the session here and at the provider.
