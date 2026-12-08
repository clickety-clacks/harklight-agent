"""One module per journey. Each lists its tests in JOURNEYS."""


class NotRun(Exception):
    """The journey could not be attempted against this stack; the message says why."""


class Journey:
    def __init__(self, name, areas, run):
        self.name, self.areas, self.run = name, areas, run
        self.id = name.split()[0]
