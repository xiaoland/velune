package main

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"strings"

	"github.com/QuantumNous/new-api/relaykit/relayconvert"
	"github.com/QuantumNous/new-api/relaykit/relayconvert/convmeta"
	"github.com/QuantumNous/new-api/relaykit/relayconvert/kitutil"
	"github.com/QuantumNous/new-api/relaykit/types"
)

func init() {
	discard := func(string) {}
	kitutil.SetLogging(discard, discard)
	kitutil.SetSystemErrorLogging(discard)
	relayconvert.SetMediaResolver(relayconvert.MediaResolver{
		GetBase64Data: func(_ context.Context, source types.FileSource, _ ...string) (string, string, error) {
			if source.IsURL() {
				return "", "application/octet-stream", nil
			}
			if inline, ok := source.(*types.Base64Source); ok && !strings.HasPrefix(inline.Base64Data, "data:") {
				if _, err := base64.StdEncoding.DecodeString(inline.Base64Data); err != nil {
					return "", "", err
				}
				return inline.Base64Data, inline.MimeType, nil
			}
			mime, data, err := dataURL(source.GetRawData())
			return data, mime, err
		},
		DecodeBase64FileData: dataURL,
	})
}

func dataURL(value string) (string, string, error) {
	header, data, ok := strings.Cut(value, ",")
	if !ok || !strings.HasPrefix(header, "data:") || !strings.HasSuffix(header, ";base64") {
		return "", "", errors.New("invalid_data_url")
	}
	if _, err := base64.StdEncoding.DecodeString(data); err != nil {
		return "", "", err
	}
	return strings.TrimSuffix(strings.TrimPrefix(header, "data:"), ";base64"), data, nil
}

func hasGeminiSignature(content any) bool {
	object, _ := content.(map[string]any)
	parts, _ := object["parts"].([]any)
	for _, raw := range parts {
		part, _ := raw.(map[string]any)
		if signature, ok := part["thoughtSignature"].(string); ok && signature != "" {
			return true
		}
	}
	return false
}

func prepare(cmd command) (*session, reply, error) {
	body, err := object(cmd.Body)
	if err != nil {
		return nil, reply{}, err
	}
	compatibilityNotes := []note{{"best_effort_projection", "request.extensions"}}
	if cmd.From == types.RelayFormatOpenAIResponses {
		for _, key := range []string{"conversation", "previous_response_id", "prompt", "context_management"} {
			if body[key] != nil {
				delete(body, key)
				compatibilityNotes = append(compatibilityNotes, note{"state_reference_omitted", key})
			}
		}
	}
	if cmd.From == types.RelayFormatOpenAI {
		if count, ok := body["n"].(json.Number); ok {
			if n, err := count.Int64(); err == nil && n > 1 {
				body["n"] = 1
				compatibilityNotes = append(compatibilityNotes, note{"first_choice_only", "n"})
			}
		}
	}
	if cmd.From == types.RelayFormatGemini {
		contents, _ := body["contents"].([]any)
		for _, content := range append(contents, body["systemInstruction"]) {
			if hasGeminiSignature(content) {
				compatibilityNotes = append(compatibilityNotes, note{"thought_signature_omitted", "thoughtSignature"})
				break
			}
		}
	}
	cmd.Body, err = json.Marshal(body)
	if err != nil {
		return nil, reply{}, err
	}
	model, _ := body["model"].(string)
	s := &session{from: cmd.From, to: cmd.To, meta: &convmeta.Values{OriginModelName: model, UpstreamModelName: model, ChannelMetaAttached: true, Options: &convmeta.Options{}}}
	if s.to == types.RelayFormatGemini {
		s.geminiCandidates = make(map[int64]bool)
	}
	// CLI transports do not require the HTTP output budget. A zero-valued
	// hook satisfies RelayKit; the private field is removed before dispatch.
	if cmd.Limit > 0 || cmd.CLI {
		s.meta.Options.Claude.DefaultMaxTokens = func(string) int { return int(cmd.Limit) }
	}
	request, err := decode(cmd.From, cmd.Body, true, false)
	if err != nil {
		return nil, reply{}, err
	}
	result, err := relayconvert.ConvertRequest(context.Background(), s.meta, cmd.To, request)
	if err != nil {
		return nil, reply{}, err
	}
	return s, reply{Body: result.Value, Notes: append(compatibilityNotes, notes(result.Diagnostics)...)}, nil
}
