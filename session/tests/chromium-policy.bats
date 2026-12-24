#!/usr/bin/env bats
# SPDX-License-Identifier: GPL-3.0-or-later
# Checks on Chromium's managed policy (#16, FS-SR-20, 21 and 23): the values
# the kiosk's lockdown depends on, so that a later edit can't quietly drop
# or loosen one.

setup() {
  session="$BATS_TEST_DIRNAME/.."
  policy="$session/chromium/ferroscreen.json"
}

# Succeeds when the policy holds each NAME=JSON-VALUE pair given.
policy_has() {
  python3 - "$policy" "$@" <<'EOF'
import json, sys
policy = json.load(open(sys.argv[1], encoding="utf-8"))
bad = 0
for pair in sys.argv[2:]:
    name, _, want = pair.partition("=")
    if name not in policy:
        print(f"{name}: not set")
        bad = 1
    elif policy[name] != json.loads(want) or type(policy[name]) is not type(json.loads(want)):
        print(f"{name}: is {json.dumps(policy[name])}, want {want}")
        bad = 1
sys.exit(bad)
EOF
}

@test "the policy is one JSON object without repeated names" {
  run python3 - "$policy" <<'EOF'
import json, sys
def pairs(items):
    names = [k for k, _ in items]
    assert len(names) == len(set(names)), "a name is repeated"
    return dict(items)
doc = json.load(open(sys.argv[1], encoding="utf-8"), object_pairs_hook=pairs)
assert isinstance(doc, dict) and doc
EOF
  [ "$status" -eq 0 ]
}

@test "every URL is blocked and only the helper's origin is allowed (FS-SR-20)" {
  policy_has 'URLBlocklist=["*"]' 'URLAllowlist=["http://127.0.0.1:7391"]'
}

@test "a new tab or window shows the screen, not Chromium's own new-tab page" {
  # The block list doesn't cover that page (seen with Chromium 156).
  policy_has 'NewTabPageLocation="http://127.0.0.1:7391/screen"'
}

@test "the allowed origin is where the launcher and ferroscreend meet by default" {
  grep -q '^url=${FERROSCREEN_KIOSK_URL:-http://127\.0\.0\.1:7391/screen}$' "$session/bin/ferroscreen-kiosk"
  grep -q '^pub const DEFAULT_LISTEN: &str = "127\.0\.0\.1:7391";$' \
    "$session/../crates/ferroscreend/src/config.rs"
}

@test "developer tools and remote debugging are off (FS-SR-21)" {
  policy_has DeveloperToolsAvailability=2 RemoteDebuggingAllowed=false
}

@test "no extensions, pop-ups, private or extra profiles" {
  policy_has 'ExtensionInstallBlocklist=["*"]' DefaultPopupsSetting=2 IncognitoModeAvailability=1 \
    BrowserGuestModeEnabled=false BrowserAddPersonEnabled=false
}

@test "no downloads, file dialogs, file access or printing" {
  policy_has DownloadRestrictions=3 AllowFileSelectionDialogs=false \
    DefaultFileSystemReadGuardSetting=2 DefaultFileSystemWriteGuardSetting=2 PrintingEnabled=false
}

@test "the features #16 lists are off" {
  policy_has TranslateEnabled=false PasswordManagerEnabled=false BrowserSignin=0 SyncDisabled=true \
    SpellcheckEnabled=false SpellCheckServiceEnabled=false SafeBrowsingProtectionLevel=0 \
    MetricsReportingEnabled=false BackgroundModeEnabled=false
}

@test "autofill is off, by the old pair of policies and by the one that replaces them" {
  # Chromium 156 marks the first two deprecated in favour of AutofillSettings;
  # an older Chromium knows only those two.
  policy_has AutofillAddressEnabled=false AutofillCreditCardEnabled=false \
    'AutofillSettings=[{"url_pattern":"*","blocked_types":["contact_info","identity_docs","travel","payments"]}]'
}

@test "whatever isn't the helper goes to a proxy address where nothing listens (FS-SR-23)" {
  # Port 9 is below 1024, so no unprivileged program can listen there and
  # play proxy. <-loopback> takes away Chromium's built-in bypass for
  # localhost, [::1], the rest of 127.0.0.0/8 and link-local addresses. The
  # bypass names the helper's port: bare 127.0.0.1 would let the page reach
  # every loopback service, FerroSpot's own included (FS-SR-10, 11).
  policy_has 'ProxySettings={"ProxyMode":"fixed_servers","ProxyServer":"127.0.0.1:9","ProxyBypassList":"<-loopback>;127.0.0.1:7391"}' \
    QuicAllowed=false 'WebRtcIPHandling="disable_non_proxied_udp"'
}

@test "every address in the policy is the helper's" {
  run python3 - "$policy" <<'EOF'
import json, re, sys
text = json.dumps(json.load(open(sys.argv[1], encoding="utf-8")))
hosts = re.findall(r"\d+\.\d+\.\d+\.\d+(?::\d+)?", text)
print(hosts)
# The helper's origin (allowlist, new-tab page, bypass) and the dead proxy;
# every address carries a port.
sys.exit(0 if sorted(hosts) == ["127.0.0.1:7391"] * 3 + ["127.0.0.1:9"] else 1)
EOF
  [ "$status" -eq 0 ]
  run grep -c '://' "$policy"
  [ "$output" -eq 2 ]
}

@test "Chromium's other calls home are off (FS-NFR-11, FS-SR-23)" {
  policy_has ComponentUpdatesEnabled=false ChromeVariations=2 DomainReliabilityAllowed=false \
    UrlKeyedAnonymizedDataCollectionEnabled=false UserFeedbackAllowed=false NetworkPredictionOptions=2 \
    SearchSuggestEnabled=false DefaultSearchProviderEnabled=false AlternateErrorPagesEnabled=false \
    BrowserNetworkTimeQueriesEnabled=false 'DnsOverHttpsMode="off"' EnableMediaRouter=false \
    PasswordLeakDetectionEnabled=false DefaultBrowserSettingEnabled=false PromotionsEnabled=false
}

@test "every policy in the file has its value pinned by a test here" {
  run python3 - "$policy" "$BATS_TEST_FILENAME" <<'EOF'
import json, re, sys
pinned = set(re.findall(r"\b([A-Z]\w+)=", open(sys.argv[2], encoding="utf-8").read()))
loose = sorted(set(json.load(open(sys.argv[1], encoding="utf-8"))) - pinned)
print(loose)
sys.exit(1 if loose else 0)
EOF
  [ "$status" -eq 0 ]
}

@test "policy_has notices a missing, a changed and a wrongly typed value" {
  run policy_has NoSuchPolicy=true
  [ "$status" -eq 1 ]
  run policy_has DeveloperToolsAvailability=1
  [ "$status" -eq 1 ]
  # 0 is not false: Chromium ignores a value of the wrong type.
  run policy_has BrowserSignin=false
  [ "$status" -eq 1 ]
}

@test "the policy sets nothing that opens the browser up again" {
  # Per-site exceptions, forced or allowed extensions, another proxy
  # setting, native helpers, files that open by themselves, and the switch
  # that hides Chromium's warning about unsafe flags.
  run python3 - "$policy" <<'EOF'
import json, re, sys
loosens = re.compile(
    r"ForUrls$|^Proxy(?!Settings$)|^ExtensionInstall(Forcelist|Allowlist|Sources)$|^ExtensionSettings$"
    r"|^NativeMessaging|^AutoOpen|^AutoLaunchProtocols|^CommandLineFlagSecurityWarningsEnabled$"
    r"|^OverrideSecurityRestrictionsOnInsecureOrigin$|^(Homepage|RestoreOnStartup)"
)
hits = [name for name in json.load(open(sys.argv[1], encoding="utf-8")) if loosens.search(name)]
print(hits)
sys.exit(1 if hits else 0)
EOF
  [ "$status" -eq 0 ]
}
