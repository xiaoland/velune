import VeluneTranscriptRendering

extension TranscriptTypography {
    static var current: Self {
        let values = AppearancePreferences.rendering.read()
        return Self(messageScale: values.messageScale, codeScale: values.codeScale, uiScale: values.uiScale, spacingScale: values.spacingScale)
    }
}
