// Lists the access tokens in the page's MSAL cache: client id, scopes, expiry. Never the token.
const sealed = [];
const out = [];
const add = (entry) => {
  if (entry && entry.credentialType === 'AccessToken') {
    out.push({clientId: entry.clientId, target: entry.target || '', expires: Number(entry.expiresOn) * 1000});
  }
};
for (let index = 0; index < localStorage.length; index++) {
  const key = localStorage.key(index);
  let entry;
  try { entry = JSON.parse(localStorage.getItem(key)); } catch (error) { continue; }
  if (!entry || typeof entry !== 'object') continue;
  if (entry.id && entry.nonce && entry.data) sealed.push([key, entry]);
  else add(entry);
}
if (sealed.length) {
  const unseal = __UNSEAL__;
  for (const [, entry] of await unseal(sealed, new Map())) add(entry);
}
return {sealed: sealed.length, tokens: out};
