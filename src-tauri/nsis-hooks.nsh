; AI on Stage NSIS Installer / Uninstaller Hooks (Issue #37)
; Codex / Claude Code 等が ai-on-stage-bridge.exe を常駐保持している間は
; Windows のファイルロックで上書き・削除に失敗するため、終了を確認するまで進めない。

!macro _AIONSTAGE_CHECK_BRIDGE_RUNNING LABEL_SUFFIX
  _aionstage_check_bridge_${LABEL_SUFFIX}:
    nsExec::ExecToStack 'cmd /C tasklist /FI "IMAGENAME eq ai-on-stage-bridge.exe" /NH | find /I "ai-on-stage-bridge.exe"'
    Pop $0
    Pop $1
    ${If} $0 == 0
      IfSilent 0 +2
        Abort "ai-on-stage-bridge.exe is still running. Close Codex / Claude Code before silent ${LABEL_SUFFIX}."
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
        "AI on Stage のローカルブリッジ（ai-on-stage-bridge.exe）が起動中です。$\r$\n$\r$\nCodex や Claude Code などの接続先アプリを完全に終了してから［再試行］を押してください。$\r$\n（起動したまま続行すると更新・削除に失敗します）" \
        IDRETRY _aionstage_check_bridge_${LABEL_SUFFIX}
      Abort
    ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro _AIONSTAGE_CHECK_BRIDGE_RUNNING "install"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro _AIONSTAGE_CHECK_BRIDGE_RUNNING "uninstall"
!macroend
