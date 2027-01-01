# Deploy the ontology

The ontology in `ontology/src/ontology.mts` ships to Foundry as a signed Marketplace bundle. Do the first deploy from your laptop. After that, a merge to `main` deploys from GitHub Actions.

Run every command from the repository root.

## First deploy, from a laptop

### 1. Check the stack

```bash
foundry config list
```

`foundry_host` must be the stack you mean. If it isn't, run `foundry login`.

### 2. Name the product

In [`foundry.yml`](../foundry.yml), set `bundle.name` and the artifact id after the colon in `bundle.mavenCoordinate` to the same product name. Set `apiNamespace` to your namespace. Do this before `foundry register`, because the signing certificate is bound to the product name.

### 3. Create the project and Marketplace store

```bash
pnpm configure
```

Pick the organization and create a new project. When it offers optional inputs, choose **Done — skip remaining optional inputs**. This writes `env.yml`.

If `env.yml` has `REPLACE_ME` values (for example group ids for restricted actions), fill them in. `foundry deploy` stops before installing while any `REPLACE_ME` is left.

### 4. Register the signing key

```bash
foundry register
```

Certificates go to `.security/certs/` and the private key stays outside the repo. Do not commit the `signingKeys` entry that this adds to `foundry.yml`. `Certificate Maven product mismatch` means you changed the product name after registering, so register again.

### 5. Build and deploy

Pick a version that was never uploaded for this product:

```bash
FOUNDRY_PRODUCT_VERSION=1.0.0 pnpm bundle
foundry deploy configure
foundry deploy
```

`foundry deploy configure` can write `REPLACE_ME` back into `env.yml`. Check it before `foundry deploy`.

Wait for the installation to finish; an upload alone is not an install. `env.yml` then has an `installation_rid`. **Commit `env.yml`**: its `installation_rid` makes every later deploy, including CI, upgrade this installation instead of creating a new one.

### 6. Verify

Open Ontology Manager and search for your `apiNamespace`. The `Task` object type and both actions should be there. The ontology RID (`ri.ontology.main.ontology.…`) is on the ontology configuration page, and the app needs it in `NEXT_PUBLIC_ONTOLOGY_RID`.

## Deploys from GitHub Actions

[`deploy-ontology.yml`](../.github/workflows/deploy-ontology.yml) runs on every push to `main` that touches `ontology/src/`, `ontology/package.json`, `foundry.yml` or `env.yml`. You can also start it by hand under **Actions → deploy-ontology**, optionally with a version.

In the repository you created from this template, configure GitHub Actions once:

1. Repository variable `FOUNDRY_URL`, for example `https://acme.palantirfoundry.com`, with no trailing slash (**Settings → Secrets and variables → Actions → Variables**).
2. Repository secret `FOUNDRY_TOKEN`: a Foundry token. `checks.yml` downloads the Foundry CLI and generates the OSDK with it. GitHub doesn't pass secrets to pull requests from forks or Dependabot, so `checks` fails on those.
3. Under **Settings → Environments**, create the `foundry` environment. By default the job expects a Foundry access token in the environment secret `FOUNDRY_DEPLOY_TOKEN`. To request a fresh token on each run, [use a service account](#deploy-with-a-service-account) instead. Both options need permission to publish to the store and upgrade the installation.

The deploy job runs only on `main`, even when started by hand. [Restrict the environment](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments#deployment-branches-and-tags) to the `main` branch too, so other branches can't use its secrets. Add required reviewers if you want someone to approve each deploy.

The job installs the Foundry CLI, then [`deploy-ontology.sh`](../scripts/ci/deploy-ontology.sh) registers a runner-local signing key, builds the bundle and runs `foundry deploy`. Until `env.yml` is committed, the script skips deployment with a warning.

### Deploy with a service account

Foundry calls a service account a **service user**. GitHub Actions exchanges a backend application's client ID and secret for a short-lived token that acts as this user. The [free Developer Tier](https://community.palantir.com/t/unhelpful-error-message-in-third-party-application-creator/929/2) does not support this OAuth client credentials grant.

#### Create the service user in Foundry

1. On the stack named by `FOUNDRY_URL`, open **Developer Console → New application**. Name the app for the repository and environment, for example `tasks-production-deploy`. Save it in a project only the deployment team can edit. Don't reuse the web app's public OAuth client.
2. Choose [**Backend service → Application permissions**](https://www.palantir.com/docs/foundry/developer-console/application-restrictions#create-an-unrestricted-application). On the Resources page, choose **No, I will not use an Ontology SDK**. Create the application and save the client ID and secret securely. Foundry shows the secret only once.
3. Under **OAuth & restrictions → Credentials & grants**, find **Client credentials grant → Service user**. Copy the service user's name for the access grants below.
4. Under **OAuth & restrictions → Restrictions & access**, set **Resource and operation restrictions** to **Unrestricted** on this app only. The CLI calls a signing endpoint that [restricted apps can't use](https://www.palantir.com/docs/foundry/developer-console/application-restrictions#no-access-to-underlying-service-endpoints), even with Marketplace read and write enabled. Leave **Marking restrictions** in place.

#### Grant access to the service user

The deploy app can use the service user's permissions. Limit those grants to the targets in `env.yml`. In each resource's sharing settings, look up the service user by name, not by client ID. These are typical [Marketplace permissions](https://www.palantir.com/docs/foundry/foundry-devops/manage-store-permissions) with default roles:

| Target                                   | Access                                                                                                 |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| Marketplace store project                | **Owner** on a dedicated store project covers signing and uploading versions.                          |
| Install folder and existing installation | **Editor** to install in the folder and read and upgrade the installation named by `installation_rid`. |
| Target ontology                          | **Ontology Editor** to install ontology changes.                                                       |
| Input datasets                           | **Viewer** on each dataset the product uses as an input.                                               |

If `env.yml` maps marking inputs, check the service user's permission to use each one. Allowing a marking in Developer Console doesn't grant it to the service user.

#### Connect the GitHub Actions job

In **Settings → Environments → foundry**, add the client ID as `FOUNDRY_DEPLOY_CLIENT_ID` and the secret as `FOUNDRY_DEPLOY_CLIENT_SECRET`. These **environment secrets** replace `FOUNDRY_DEPLOY_TOKEN`. Leave the repository secret `FOUNDRY_TOKEN` for `checks.yml` unchanged. Never put the client secret in `env.yml` or the web app.

In your copy of [`deploy-ontology.yml`](../.github/workflows/deploy-ontology.yml), remove **Check Foundry setup** and replace **Install Foundry CLI** with the step below. It combines the setup check and [token request](https://www.palantir.com/docs/foundry/platform-security-third-party/writing-oauth2-clients#client-credentials-grant) so only this step receives the client credentials. Leave **Build and deploy** unchanged.

The example uses `curl` 8.3 or newer and `jq` on the Ubuntu runner. The `--variable` options let `curl` read credentials from the environment without putting their values on the command line.

```yaml
- name: Install Foundry CLI
  env:
    FOUNDRY_DEPLOY_CLIENT_ID: ${{ secrets.FOUNDRY_DEPLOY_CLIENT_ID }}
    FOUNDRY_DEPLOY_CLIENT_SECRET: ${{ secrets.FOUNDRY_DEPLOY_CLIENT_SECRET }}
  run: |
    set -euo pipefail
    bash scripts/ci/check-foundry-setup.sh FOUNDRY_DEPLOY_CLIENT_ID FOUNDRY_DEPLOY_CLIENT_SECRET
    token="$(
      curl -fsS --proto '=https' \
        --variable %FOUNDRY_DEPLOY_CLIENT_ID --variable %FOUNDRY_DEPLOY_CLIENT_SECRET \
        --expand-user '{{FOUNDRY_DEPLOY_CLIENT_ID}}:{{FOUNDRY_DEPLOY_CLIENT_SECRET}}' \
        --data grant_type=client_credentials "$FOUNDRY_URL/multipass/api/oauth2/token" |
        jq -er '.access_token | strings | select(length > 0)'
    )"
    unset FOUNDRY_DEPLOY_CLIENT_ID FOUNDRY_DEPLOY_CLIENT_SECRET
    printf '::add-mask::%s\n' "${token:?Foundry returned no access token}"
    token_file="$(mktemp "$RUNNER_TEMP/foundry-token.XXXXXX")"
    printf '%s' "$token" > "$token_file"
    echo "FOUNDRY_CLI_TOKEN_PATH=$token_file" >> "$GITHUB_ENV"
    echo "FOUNDRY_EXTERNAL_HOST=$FOUNDRY_URL" >> "$GITHUB_ENV"
    FOUNDRY_TOKEN="$token" bash scripts/ci/install-foundry-cli.sh
    printf '%s\n' "$HOME/.local/bin" "$HOME/.foundry/bin" >> "$GITHUB_PATH"
```

On the next deploy, check that Marketplace shows the new version on the **existing installation**, not just in the store. If `foundry register` fails with `Marketplace:IssueCertificatePermissionDenied`, check both the app's resource and operation restrictions and the service user's access to the store project.

## Versions

Marketplace versions are immutable: a store rejects a version it already has (`Product version already uploaded`). With no version given, CI reads the installed version and adds one patch. If an upload succeeded but its install failed, the installed version trails the newest upload. In that case, run the workflow by hand with a higher version.

## Remove a deployment

The CLI has no uninstall. In Marketplace, uninstall the product named by `bundle.name`. Then search Ontology Manager for the `apiNamespace` and delete anything still listed. Trash the project `pnpm configure` created once you have confirmed that you own it. Uploaded versions stay in the store.
