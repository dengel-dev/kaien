// Shared reactive state for the architecture visualizer.
// Must use a class — $state() is only valid as a class field or variable
// declaration, not inside an object literal.
class ArchitectureState {
	alertCount = $state(0);
}

export const architectureState = new ArchitectureState();
