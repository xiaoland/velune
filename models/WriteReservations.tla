------------------------------ MODULE WriteReservations -----------------------------
EXTENDS Naturals

CONSTANTS OrdinaryLimit, ControlLimit, TotalLimit
VARIABLES ordinary, control

ASSUME /\ OrdinaryLimit \in Nat
       /\ ControlLimit \in Nat
       /\ TotalLimit \in Nat
       /\ TotalLimit > 0
       /\ OrdinaryLimit + ControlLimit > 0

Init == ordinary = 0 /\ control = 0

ReserveOrdinary ==
    /\ ordinary < OrdinaryLimit
    /\ ordinary + control < TotalLimit
    /\ ordinary' = ordinary + 1
    /\ UNCHANGED control

ReserveControl ==
    /\ control < ControlLimit
    /\ ordinary + control < TotalLimit
    /\ control' = control + 1
    /\ UNCHANGED ordinary

ReleaseOrdinary ==
    /\ ordinary > 0
    /\ ordinary' = ordinary - 1
    /\ UNCHANGED control

ReleaseControl ==
    /\ control > 0
    /\ control' = control - 1
    /\ UNCHANGED ordinary

Next == ReserveOrdinary \/ ReserveControl \/ ReleaseOrdinary \/ ReleaseControl
Spec == Init /\ [][Next]_<<ordinary, control>>

WithinReservationBudget ==
    /\ ordinary \in 0..OrdinaryLimit
    /\ control \in 0..ControlLimit
    /\ ordinary + control <= TotalLimit
======================================================================================
