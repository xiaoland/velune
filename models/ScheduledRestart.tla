------------------------------ MODULE ScheduledRestart ------------------------------
Phases == {"waiting", "dispatching", "running", "completed",
           "failed", "outcome unknown", "skipped"}
Receipts == {"no receipt", "success", "failure", "cancelled"}
TerminalPhases == {"completed", "failed", "outcome unknown", "skipped"}

VARIABLES initialPhase, phase, receipt, restarted

RestartPhase(before, savedReceipt) ==
    CASE before = "waiting" -> "skipped"
      [] before \in {"dispatching", "running"} ->
           CASE savedReceipt = "success" -> "completed"
             [] savedReceipt \in {"failure", "cancelled"} -> "failed"
             [] OTHER -> "outcome unknown"
      [] OTHER -> before

Init ==
    /\ initialPhase \in Phases
    /\ phase = initialPhase
    /\ receipt \in Receipts
    /\ restarted = FALSE

Restart ==
    /\ phase' = RestartPhase(phase, receipt)
    /\ restarted' = TRUE
    /\ UNCHANGED <<initialPhase, receipt>>

Spec == Init /\ [][Restart]_<<initialPhase, phase, receipt, restarted>>

SettledAfterRestart == restarted => phase \in TerminalPhases
RepeatedRestartStaysSettled == restarted => phase = RestartPhase(initialPhase, receipt)
KnownOutcomeSurvivesRestart ==
    restarted /\ initialPhase \in {"dispatching", "running"} /\ receipt # "no receipt"
        => phase = IF receipt = "success" THEN "completed" ELSE "failed"
======================================================================================
