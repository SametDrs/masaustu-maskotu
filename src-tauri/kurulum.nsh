; Kurulum sonunda hook'ları sorar, kaldırmadan önce hook'ları siler.
; Görünen ad yalnızca burada verilir: productName değişirse hook'lar, ayarlar ve güncelleme kopar.
!define GORUNEN_AD "Masaüstü Maskotu"

; Şablonun açtığı ${PRODUCTNAME}.lnk kısayolunu görünen ada çevirir. Rename AppUserModelID'yi korur,
; silinmiş kısayolu yeniden yaratmaz.
!macro MASKOT_KISAYOL_ADLANDIR klasor
  !insertmacro IsShortcutTarget "${klasor}\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  Pop $0
  ${If} $0 = 1
    ${IfNot} ${FileExists} "${klasor}\${GORUNEN_AD}.lnk"
      Rename "${klasor}\${PRODUCTNAME}.lnk" "${klasor}\${GORUNEN_AD}.lnk"
    ${Else}
      !insertmacro IsShortcutTarget "${klasor}\${GORUNEN_AD}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      Pop $0
      ${If} $0 = 1
        Delete "${klasor}\${PRODUCTNAME}.lnk"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro MASKOT_KISAYOL_SIL klasor
  !insertmacro IsShortcutTarget "${klasor}\${GORUNEN_AD}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  Pop $0
  ${If} $0 = 1
    !insertmacro UnpinShortcut "${klasor}\${GORUNEN_AD}.lnk"
    Delete "${klasor}\${GORUNEN_AD}.lnk"
  ${EndIf}
!macroend

; Bitiş sayfasındaki masaüstü kısayolu kurulum bölümünden sonra açılır; şablonun işlevi sarılır.
!macro NSIS_HOOK_PREFINISHPAGE
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION MaskotMasaustuKisayolu
  Function MaskotMasaustuKisayolu
    Call CreateOrUpdateDesktopShortcut
    !insertmacro MASKOT_KISAYOL_ADLANDIR "$DESKTOP"
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Güncellemede de çalışır, 0.5.0'dan gelenler yeni adı görsün.
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${GORUNEN_AD}"
  !insertmacro MASKOT_KISAYOL_ADLANDIR "$SMPROGRAMS"
  !insertmacro MASKOT_KISAYOL_ADLANDIR "$DESKTOP"
  ${If} $UpdateMode <> 1
    MessageBox MB_YESNO|MB_ICONQUESTION "Maskot, Claude Code onay beklerken ve işi bitince seni uyarabilsin diye Claude ayarlarına hook eklensin mi?$\r$\n$\r$\nÖnce ayar dosyanın yedeği alınır, mevcut hook'ların korunur. Sonradan Ayarlar > Claude bağlantısı bölümünden kaldırabilirsin." /SD IDNO IDNO hook_bitti
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --hook-kur' $0
    ; Kodlar install.rs içindeki Left ile aynı.
    ${If} $0 == 1
      MessageBox MB_OK|MB_ICONEXCLAMATION "Hook'lar eklenemedi, ayar dosyana dokunulmadı. Uygulamayı açıp Ayarlar > Claude bağlantısı bölümünden yeniden dene." /SD IDOK
    ${ElseIf} $0 == 2
      MessageBox MB_OK|MB_ICONEXCLAMATION "Hook'lar eklenemedi, hiçbir ayar dosyası değişmedi. Kullanıcı klasöründeki .claude\settings.json içinde eski, güvenli olmayan hook'lar duruyor. Uygulamayı açıp Ayarlar > Claude bağlantısı bölümünden yeniden dene." /SD IDOK
    ${ElseIf} $0 == 3
      MessageBox MB_OK|MB_ICONEXCLAMATION "Hook'lar CLAUDE_CONFIG_DIR klasöründeki settings.json dosyasına eklendi. Kullanıcı klasöründeki .claude\settings.json değiştirilemedi, içinde eski, güvenli olmayan hook'lar duruyor. Uygulamayı açıp Ayarlar > Claude bağlantısı bölümünden Yeniden kur'a bas." /SD IDOK
    ${ElseIf} $0 != 0
      MessageBox MB_OK|MB_ICONEXCLAMATION "Hook'ların eklenmesi tamamlanamadı. Uygulamayı açıp Ayarlar > Claude bağlantısı bölümünden durumuna bak." /SD IDOK
    ${EndIf}
    hook_bitti:
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    !insertmacro MASKOT_KISAYOL_SIL "$SMPROGRAMS"
    !insertmacro MASKOT_KISAYOL_SIL "$DESKTOP"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --hook-kaldir' $0
    ${If} $0 <> 0
      MessageBox MB_OK|MB_ICONEXCLAMATION "Hook'ların bir kısmı kaldırılamadı. Claude ayar dosyandan (CLAUDE_CONFIG_DIR ayarlıysa oradaki settings.json dosyasından da) 127.0.0.1:47831 adresli , --claude-olay ve --baslat içeren hook'ları, .gemini klasöründeki config\hooks.json ve antigravity-cli\settings.json dosyalarından --agy- içeren satırları elle silebilirsin." /SD IDOK
    ${EndIf}
  ${EndIf}
!macroend
