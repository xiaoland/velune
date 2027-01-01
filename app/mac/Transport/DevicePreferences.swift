import Foundation
import VeluneBindings

extension Transport {
    func setConversationBrowserPreferences(_ preferences: ConversationBrowserPreferences) throws -> ConfigurationSnapshot {
        try withApplication("setConversationBrowserPreferences", .writes, .configurationWrite) {
            try $0.setConversationBrowserPreferences(preferences: preferences)
        }
    }

    func setStatusLine(_ items: [StatusLineItem]) throws -> [StatusLineItem] {
        try withApplication("setStatusLine", .changesConfiguration, .configurationWrite) {
            try $0.setStatusLine(items: items)
        }
    }

    func setOutlinePresentation(_ presentation: OutlinePresentation) throws -> OutlinePresentation {
        try withApplication("setOutlinePresentation", .changesConfiguration, .configurationWrite) {
            try $0.setOutlinePresentation(presentation: presentation)
        }
    }

    func setLinkedConversationOpening(_ opening: LinkedConversationOpening) throws -> LinkedConversationOpening {
        try withApplication("setLinkedConversationOpening", .changesConfiguration, .configurationWrite) {
            try $0.setLinkedConversationOpening(opening: opening)
        }
    }

    func setUsageDisplay(_ display: UsageDisplay) throws -> UsageDisplay {
        try withApplication("setUsageDisplay", .changesConfiguration, .configurationWrite) {
            try $0.setUsageDisplay(display: display)
        }
    }

    func setContextUsageDisplay(_ display: UsageDisplay) throws -> UsageDisplay {
        try withApplication("setContextUsageDisplay", .changesConfiguration, .configurationWrite) {
            try $0.setContextUsageDisplay(display: display)
        }
    }

    func setConversationBrowserLimits(_ limits: ConversationBrowserLimits) throws -> ConversationBrowserLimits {
        try withApplication("setConversationBrowserLimits", .changesConfiguration, .configurationWrite) {
            try $0.setConversationBrowserLimits(limits: limits)
        }
    }

    func configurationEditor() throws -> ConfigurationEditor {
        try withApplication("configurationEditor", .reads, .configurationRead) { try $0.configurationEditor() }
    }
}
