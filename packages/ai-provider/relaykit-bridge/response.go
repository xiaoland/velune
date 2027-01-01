package main

import (
	"encoding/json"
	"errors"

	"github.com/QuantumNous/new-api/relaykit/relayconvert"
	"github.com/QuantumNous/new-api/relaykit/relayconvert/convmeta"
	"github.com/QuantumNous/new-api/relaykit/types"
)

type session struct {
	from, to                                            types.RelayFormat
	meta                                                *convmeta.Values
	stream                                              *relayconvert.ResponseStreamState
	terminal, finishSeen, finalized, usageSeen          bool
	inputKnown, outputKnown, cacheKnown, reasoningKnown bool
	cacheCreationKnown                                  bool
	claudeUsage                                         map[string]any
	geminiUsage                                         map[string]any
	geminiCandidates                                    map[int64]bool
	geminiSignatureOmitted                              bool
	cachedTokens, reasoningTokens                       json.Number
}

func child(value map[string]any, key string) map[string]any {
	result, _ := value[key].(map[string]any)
	return result
}

func (s *session) observeGemini(value map[string]any, streaming bool) error {
	if reason, ok := child(value, "promptFeedback")["blockReason"].(string); ok && reason != "" && reason != "BLOCK_REASON_UNSPECIFIED" {
		return errors.New("upstream_error")
	}
	candidates, _ := value["candidates"].([]any)
	if !streaming && len(candidates) == 0 {
		return errors.New("candidates")
	}
	for _, raw := range candidates {
		candidate, ok := raw.(map[string]any)
		if !ok {
			return errors.New("candidate")
		}
		var index int64
		if rawIndex, exists := candidate["index"]; exists {
			number, ok := rawIndex.(json.Number)
			if !ok {
				return errors.New("candidate_index")
			}
			parsed, err := number.Int64()
			if err != nil || parsed < 0 {
				return errors.New("candidate_index")
			}
			index = parsed
		}
		reason, _ := candidate["finishReason"].(string)
		finished := reason != "" && reason != "FINISH_REASON_UNSPECIFIED" && reason != "CONTINUATION"
		if !streaming && !finished {
			return errors.New("finish_reason")
		}
		s.geminiCandidates[index] = s.geminiCandidates[index] || finished
		s.geminiSignatureOmitted = s.geminiSignatureOmitted || hasGeminiSignature(candidate["content"])
	}
	usage := child(value, "usageMetadata")
	if usage == nil {
		return nil
	}
	s.usageSeen = true
	if streaming {
		for key, previous := range s.geminiUsage {
			if _, present := usage[key]; !present && key != "totalTokenCount" {
				usage[key] = previous
			}
		}
	}
	s.geminiUsage = usage
	s.inputKnown = s.inputKnown || usage["promptTokenCount"] != nil
	s.outputKnown = s.outputKnown || usage["candidatesTokenCount"] != nil ||
		(usage["promptTokenCount"] != nil && usage["totalTokenCount"] != nil)
	s.cacheKnown = s.cacheKnown || usage["cachedContentTokenCount"] != nil
	s.reasoningKnown = s.reasoningKnown || usage["thoughtsTokenCount"] != nil
	return nil
}

func (s *session) geminiFinished() bool {
	for _, finished := range s.geminiCandidates {
		if !finished {
			return false
		}
	}
	return len(s.geminiCandidates) > 0
}

func (s *session) observe(value map[string]any, stream bool) error {
	if value["error"] != nil || value["type"] == "error" || value["type"] == "response.failed" || value["type"] == "response.error" {
		return errors.New("upstream_error")
	}
	switch s.to {
	case types.RelayFormatGemini:
		return s.observeGemini(value, stream)
	case types.RelayFormatOpenAI:
		choices, _ := value["choices"].([]any)
		if !stream && len(choices) == 0 {
			return errors.New("choices")
		}
		for _, choice := range choices {
			item, _ := choice.(map[string]any)
			if !stream {
				if reason, ok := item["finish_reason"].(string); !ok || reason == "" {
					return errors.New("finish_reason")
				}
			}
			if reason, ok := item["finish_reason"].(string); ok && reason != "" {
				s.finishSeen = true
			}
		}
	case types.RelayFormatOpenAIResponses:
		response := value
		if stream {
			response = child(value, "response")
		}
		if response != nil {
			status, _ := response["status"].(string)
			if status == "failed" || status == "cancelled" || (!stream && status != "completed" && status != "incomplete") {
				return errors.New("response_status")
			}
		}
		if kind := value["type"]; kind == "response.completed" || kind == "response.incomplete" || kind == "response.done" {
			if response == nil || response["error"] != nil || (response["status"] != "completed" && response["status"] != "incomplete") {
				return errors.New("response_status")
			}
			s.terminal = true
		}
	case types.RelayFormatClaude:
		if !stream {
			if reason, ok := value["stop_reason"].(string); !ok || reason == "" {
				return errors.New("stop_reason")
			}
		}
		if reason, ok := child(value, "delta")["stop_reason"].(string); ok && reason != "" {
			s.finishSeen = true
		}
		if value["type"] == "message_stop" {
			if !s.finishSeen {
				return errors.New("truncated")
			}
			s.terminal = true
		}
	}
	for _, usage := range []map[string]any{child(value, "usage"), child(child(value, "response"), "usage"), child(child(value, "message"), "usage")} {
		s.usageSeen = s.usageSeen || usage != nil
		input, output, cache, reasoning := "input_tokens", "output_tokens", "input_tokens_details", "output_tokens_details"
		if s.to == types.RelayFormatOpenAI {
			input, output, cache, reasoning = "prompt_tokens", "completion_tokens", "prompt_tokens_details", "completion_tokens_details"
		}
		s.inputKnown = s.inputKnown || usage[input] != nil
		s.outputKnown = s.outputKnown || usage[output] != nil
		s.cacheKnown = s.cacheKnown || child(usage, cache)["cached_tokens"] != nil || usage["cache_read_input_tokens"] != nil
		s.reasoningKnown = s.reasoningKnown || child(usage, reasoning)["reasoning_tokens"] != nil
		s.cacheCreationKnown = s.cacheCreationKnown || usage["cache_creation_input_tokens"] != nil || usage["claude_cache_creation_5_m_tokens"] != nil || usage["claude_cache_creation_1_h_tokens"] != nil
		if s.from == types.RelayFormatGemini {
			if count, ok := child(usage, cache)["cached_tokens"].(json.Number); ok {
				s.cachedTokens = count
			} else if count, ok := usage["cache_read_input_tokens"].(json.Number); ok {
				s.cachedTokens = count
			}
			if count, ok := child(usage, reasoning)["reasoning_tokens"].(json.Number); ok {
				s.reasoningTokens = count
			}
		}
	}
	return nil
}
func (s *session) output(value any) (any, error) {
	if event, ok := value.(relayconvert.ChatToResponsesStreamEvent); ok {
		value = event.Payload
	}
	data, err := json.Marshal(value)
	if err != nil {
		return nil, err
	}
	body, err := object(data)
	if err != nil {
		return nil, err
	}
	if s.from == types.RelayFormatGemini {
		s.geminiOutputUsage(body)
		return body, nil
	}
	for _, owner := range []map[string]any{body, child(body, "response"), child(body, "message")} {
		usage := child(owner, "usage")
		for _, key := range []string{"billing_usage", "usage_source", "usage_semantic", "claude_cache_creation_1_h_tokens", "claude_cache_creation_5_m_tokens"} {
			delete(usage, key)
		}
		if s.from == types.RelayFormatOpenAI {
			for _, key := range []string{"input_tokens", "output_tokens", "input_tokens_details", "output_tokens_details"} {
				delete(usage, key)
			}
		} else {
			for _, key := range []string{"prompt_tokens", "completion_tokens", "prompt_tokens_details", "completion_tokens_details"} {
				delete(usage, key)
			}
		}
		if s.from == types.RelayFormatClaude {
			if !s.cacheKnown {
				delete(usage, "cache_read_input_tokens")
			}
			if !s.cacheCreationKnown {
				delete(usage, "cache_creation_input_tokens")
				delete(usage, "cache_creation")
			}
		}
		if owner == nil || s.from == types.RelayFormatClaude {
			continue
		}
		if !s.usageSeen {
			if _, ok := owner["usage"]; ok {
				owner["usage"] = nil
			}
			continue
		}
		input, output, cache, reasoning := "input_tokens", "output_tokens", "input_tokens_details", "output_tokens_details"
		if s.from == types.RelayFormatOpenAI {
			input, output, cache, reasoning = "prompt_tokens", "completion_tokens", "prompt_tokens_details", "completion_tokens_details"
		}
		if !s.inputKnown {
			delete(usage, input)
		}
		if !s.outputKnown {
			delete(usage, output)
		}
		if !s.inputKnown || !s.outputKnown {
			delete(usage, "total_tokens")
		} else if s.to == types.RelayFormatGemini && s.geminiUsage != nil && s.geminiUsage["totalTokenCount"] == nil {
			delete(usage, "total_tokens")
		}
		if !s.cacheKnown {
			delete(usage, cache)
		}
		if !s.reasoningKnown {
			delete(usage, reasoning)
		}
		// Responses clients require all three totals whenever usage is present.
		// CLI agents may provide no counters or only one side of a turn.
		if s.from == types.RelayFormatOpenAIResponses && usage != nil &&
			(usage[input] == nil || usage[output] == nil || usage["total_tokens"] == nil) {
			owner["usage"] = nil
		}
	}
	return body, nil
}
func (s *session) events(results []relayconvert.ResponseResult) (reply, error) {
	out := reply{}
	for _, result := range results {
		if result.Value == nil {
			continue
		}
		value, err := s.output(result.Value)
		if err != nil {
			return reply{}, err
		}
		out.Events = append(out.Events, value)
	}
	out.Notes = s.responseNotes(s.stream.Diagnostics())
	return out, nil
}

func (s *session) responseNotes(diagnostics []types.ConversionDiagnostic) []note {
	result := notes(diagnostics)
	if !s.inputKnown || !s.outputKnown {
		result = append(result, note{"usage_unreported", "usage"})
	}
	if s.geminiSignatureOmitted {
		result = append(result, note{"thought_signature_omitted", "thoughtSignature"})
	}
	return result
}

func (s *session) geminiOutputUsage(body map[string]any) {
	usage := child(body, "usageMetadata")
	if !s.usageSeen || len(usage) == 0 {
		delete(body, "usageMetadata")
		return
	}
	for _, key := range []string{"billing_usage", "toolUsePromptTokenCount", "toolUsePromptTokensDetails", "promptTokensDetails", "candidatesTokensDetails", "cachedContentTokenCount", "thoughtsTokenCount"} {
		delete(usage, key)
	}
	if !s.inputKnown {
		delete(usage, "promptTokenCount")
	}
	if !s.outputKnown {
		delete(usage, "candidatesTokenCount")
	}
	if !s.inputKnown || !s.outputKnown {
		delete(usage, "totalTokenCount")
	}
	if s.cachedTokens != "" {
		usage["cachedContentTokenCount"] = s.cachedTokens
	}
	if output, ok := usage["candidatesTokenCount"].(json.Number); ok && s.reasoningTokens != "" {
		total, totalErr := output.Int64()
		thoughts, thoughtsErr := s.reasoningTokens.Int64()
		if totalErr == nil && thoughtsErr == nil && thoughts >= 0 && total >= thoughts {
			usage["candidatesTokenCount"] = total - thoughts
			usage["thoughtsTokenCount"] = s.reasoningTokens
		}
	}
	if len(usage) == 0 {
		delete(body, "usageMetadata")
	}
}
