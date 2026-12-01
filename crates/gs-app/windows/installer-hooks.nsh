; Installer-time Windows firewall rule.
;
; The app never needs an open port to work: the client proxy binds loopback
; only, and the host reaches friends through the iroh relay. Direct paths do
; use an inbound UDP socket, though, and the first time Windows sees one it can
; show a "Windows Defender Firewall has blocked some features" prompt. Pre-
; creating a program-scoped rule removes that prompt. It is deliberately:
;   * program-scoped (`program="$INSTDIR\goldsrc-p2p.exe"`), not port-scoped;
;   * limited to the private and domain profiles, never the public one;
;   * best effort - a failure is printed and never fails the install, because a
;     user without a firewall service (or a policy-managed box) must still get
;     a working install.
;
; `netsh` runs as the invoking user. Adding a program-scoped rule for a program
; the user can already execute does not require elevation, and the whole
; installer runs with `RequestExecutionLevel user` (`installMode:
; "currentUser"`), so nothing here can silently request administrator rights.
;
; Tauri inserts the hooks with `!include` before any `!define` that the
; template itself declares (MANUFACTURER, MAINBINARYNAME, ...), so the name used
; here is a literal that must match `bundle.windows.nsis` expectations in
; docs/PACKAGING.md. `$INSTDIR` is a built-in NSIS variable and is valid here.

!define GS_FIREWALL_RULE "GoldSrc P2P (per-user)"

; Adds the rule. Called from NSIS_HOOK_POSTINSTALL below.
Function GsAddFirewallRule
  DetailPrint "Allowing GoldSrc P2P through Windows Firewall (private networks)..."
  nsExec::ExecToStack 'netsh advfirewall firewall add rule name="${GS_FIREWALL_RULE}" dir=in action=allow program="$INSTDIR\goldsrc-p2p.exe" protocol=udp profile=private,domain enable=yes'
  Pop $0
  ${If} $0 != "0"
    DetailPrint "Firewall rule not added (netsh returned $0); GoldSrc P2P still works, Windows may ask once."
  ${EndIf}
FunctionEnd

; Removes the rule. Idempotent: deleting a rule that does not exist returns a
; non-zero exit code and is ignored on purpose.
Function un.GsRemoveFirewallRule
  DetailPrint "Removing the GoldSrc P2P firewall rule..."
  nsExec::ExecToStack 'netsh advfirewall firewall delete rule name="${GS_FIREWALL_RULE}" program="$INSTDIR\goldsrc-p2p.exe"'
  Pop $0
FunctionEnd

!macro NSIS_HOOK_POSTINSTALL
  Call GsAddFirewallRule
!macroend

; Installing over an existing copy runs the uninstaller first; the rule is
; re-added by POSTINSTALL afterwards, so removing it here cannot leave a gap.
!macro NSIS_HOOK_PREUNINSTALL
  Call un.GsRemoveFirewallRule
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Belt and braces: PREUNINSTALL can be skipped when the user cancels the
  ; prior uninstall during an upgrade.
  Call un.GsRemoveFirewallRule
!macroend
