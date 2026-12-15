import React from 'react';
import type { Mocked } from 'vitest';
import { render, screen, fireEvent, within, waitFor } from '@testing-library/react';
import { setupMockDatabase } from '@/components/timer/__mocks__/setup';
import { ProjectsPage } from './ProjectsPage';
import { DatabaseContextType, useDatabase } from '@/contexts/DatabaseContext';
import { useProjects } from '@/contexts/ProjectsContext';
import { Project } from '@/types/project';
import { TestProviders } from '@/test-utils/test-db-context';

let mockDatabase: Mocked<DatabaseContextType>;

// Mock the useProjects hook and provider
vi.mock('@/contexts/ProjectsContext', () => {
  const mockProjectsContext: {
    projects: Array<{
      projectId: number;
      name: string;
      description: string;
      createdAt: Date;
      updatedAt: Date;
    }>;
    isLoading: boolean;
    error: Error | null;
    refreshProjects: () => Promise<unknown>;
  } = {
    projects: [],
    isLoading: false,
    error: null,
    refreshProjects: vi.fn().mockImplementation(async () => {
      const dbProjects = await mockDatabase.getAllProjects();
      mockProjectsContext.projects = dbProjects.map((p: Project) => ({
        projectId: p.projectId,
        name: p.name,
        description: p.description || '',
        createdAt: new Date(p.createdAt),
        updatedAt: new Date(p.createdAt),
      }));
      return dbProjects;
    }),
  };

  return {
    useProjects: vi.fn().mockReturnValue(mockProjectsContext),
    ProjectsProvider: ({ children }: { children: React.ReactNode }) => <>{children}</>,
  };
});

// Mock sessions hook used by ProjectsPage so it doesn't depend on AppProvider
vi.mock('@/state/hooks/useAppState', () => ({
  useSessions: vi.fn().mockReturnValue({
    sessions: [],
    setSessions: vi.fn(),
  }),
}));

describe('ProjectsPage', () => {
  beforeEach(() => {
    mockDatabase = setupMockDatabase();

    // Reset all mocks
    vi.clearAllMocks();

    // Have the mocked useDatabase hook return our mock database instance by default
    (useDatabase as unknown as ReturnType<typeof vi.fn>).mockReturnValue(mockDatabase);

    (mockDatabase.getAllTags as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    (mockDatabase.getSessions as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    (mockDatabase.getTagsForProject as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 0 });
  });

  it('renders the projects page with title', async () => {
    render(<ProjectsPage />, { wrapper: TestProviders });
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Projects' })).toBeInTheDocument();
    });
  });

  it('shows add project modal when clicking add button', async () => {
    render(<ProjectsPage />, { wrapper: TestProviders });
    await waitFor(() => {
      expect(screen.queryByText('Loading...')).not.toBeInTheDocument();
    });

    const addButton = screen.getByRole('button', { name: /add project/i });
    fireEvent.click(addButton);

    expect(screen.getByRole('heading', { name: 'Add New Project' })).toBeInTheDocument();
    expect(screen.getByRole('textbox', { name: /project name/i })).toBeInTheDocument();
  });

  it('adds a new project when submitting the form', async () => {
    // Create a variable to store our projects
    let projects: Array<{
      projectId: number;
      name: string;
      description: string;
      createdAt: string;
    }> = [];

    // Set up both database mocks to use the same projects array
    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockImplementation(
      async () => projects as unknown as Project[]
    );
    (mockDatabase.createProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (name: string) => {
        const newProject = {
          projectId: 1,
          name,
          description: '',
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
        };
        projects = [newProject];
        return newProject as unknown as Project;
      }
    );

    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 1 });

    // Mock the database context to use our mock
    (useDatabase as ReturnType<typeof vi.fn>).mockReturnValue({
      getAllProjects: mockDatabase.getAllProjects,
      createProject: mockDatabase.createProject,
      updateProject: mockDatabase.updateProject,
      deleteProject: mockDatabase.deleteProject,
      getSessions: mockDatabase.getSessions,
      getAllTags: mockDatabase.getAllTags,
      getTagsForProject: mockDatabase.getTagsForProject,
      setProjectTags: mockDatabase.setProjectTags,
    } as unknown as DatabaseContextType);

    render(<ProjectsPage />, { wrapper: TestProviders });
    await waitFor(() => {
      expect(screen.queryByText('Loading...')).not.toBeInTheDocument();
    });

    // Open modal
    const addButton = screen.getByRole('button', { name: /add project/i });
    fireEvent.click(addButton);

    // Fill and submit form (no tags selected)
    const input = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(input, { target: { value: 'New Test Project' } });

    // Find the submit button within the form
    const form = screen.getByRole('form');
    const submitButton = within(form).getByRole('button', { name: /add project/i });
    fireEvent.click(submitButton);

    // Wait for the project to appear
    await waitFor(() => {
      expect(screen.getByText('New Test Project')).toBeInTheDocument();
      expect(mockDatabase.setProjectTags).toHaveBeenCalledWith(1, []);
    });
  });

  it('persists selected tags for a new project', async () => {
    // Prepare tags
    const availableTags = [
      { id: 1, name: 'Frontend', color: '#007bff', createdAt: new Date(), updatedAt: new Date() },
      { id: 2, name: 'Backend', color: '#22c55e', createdAt: new Date(), updatedAt: new Date() },
    ];

    (mockDatabase.getAllTags as ReturnType<typeof vi.fn>).mockResolvedValue(availableTags);

    let projects: Array<Project> = [];

    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockImplementation(
      async () => projects
    );
    (mockDatabase.createProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (name: string) => {
        const newProject: Project = {
          projectId: 1,
          name,
          description: '',
          color: undefined,
          createdAt: new Date(),
          updatedAt: new Date(),
        };
        projects = [newProject];
        return newProject;
      }
    );
    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 2 });

    (useDatabase as ReturnType<typeof vi.fn>).mockReturnValue({
      getAllProjects: mockDatabase.getAllProjects,
      createProject: mockDatabase.createProject,
      updateProject: mockDatabase.updateProject,
      deleteProject: mockDatabase.deleteProject,
      getSessions: mockDatabase.getSessions,
      getAllTags: mockDatabase.getAllTags,
      getTagsForProject: mockDatabase.getTagsForProject,
      setProjectTags: mockDatabase.setProjectTags,
    } as unknown as DatabaseContextType);

    render(<ProjectsPage />, { wrapper: TestProviders });
    await waitFor(() => {
      expect(screen.queryByText('Loading...')).not.toBeInTheDocument();
    });

    // Open modal
    const addButton = screen.getByRole('button', { name: /add project/i });
    fireEvent.click(addButton);

    // Select a couple of tags
    const frontendChip = screen.getByText('Frontend');
    const backendChip = screen.getByText('Backend');
    fireEvent.click(frontendChip);
    fireEvent.click(backendChip);

    // Set project name and submit
    const input = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(input, { target: { value: 'Tagged Project' } });
    const form = screen.getByRole('form');
    const submitButton = within(form).getByRole('button', { name: /add project/i });
    fireEvent.click(submitButton);

    await waitFor(() => {
      expect(mockDatabase.setProjectTags).toHaveBeenCalledWith(1, [1, 2]);
    });
  });

  it('shows error when creating project with duplicate name', async () => {
    // Create a variable to store our projects
    let projects: Array<{
      projectId: number;
      name: string;
      description: string;
      createdAt: string;
    }> = [];

    // Set up both database mocks to use the same projects array
    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockImplementation(
      async () => projects as unknown as Project[]
    );
    (mockDatabase.createProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (name: string) => {
        // Check for duplicate name
        if (projects.some(p => p.name === name)) {
          throw new Error('A project with this name already exists');
        }
        const newProject = {
          projectId: projects.length + 1,
          name,
          description: '',
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
        };
        projects = [...projects, newProject];
        return newProject as unknown as Project;
      }
    );

    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 1 });

    // Mock the database context to use our mock
    (useDatabase as ReturnType<typeof vi.fn>).mockReturnValue({
      getAllProjects: mockDatabase.getAllProjects,
      createProject: mockDatabase.createProject,
      updateProject: mockDatabase.updateProject,
      deleteProject: mockDatabase.deleteProject,
      getSessions: mockDatabase.getSessions,
      getAllTags: mockDatabase.getAllTags,
      getTagsForProject: mockDatabase.getTagsForProject,
      setProjectTags: mockDatabase.setProjectTags,
    } as unknown as DatabaseContextType);

    render(<ProjectsPage />, { wrapper: TestProviders });

    // Wait for loading to finish
    await waitFor(() => {
      expect(screen.queryByText('Loading...')).not.toBeInTheDocument();
    });

    // Add first project
    const addButton = screen.getByRole('button', { name: /add project/i });
    fireEvent.click(addButton);
    const input = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(input, { target: { value: 'Test Project' } });
    const form = screen.getByRole('form');
    const submitButton = within(form).getByRole('button', { name: /add project/i });
    fireEvent.click(submitButton);

    // Wait for first project to appear
    await waitFor(() => {
      expect(screen.getByText('Test Project')).toBeInTheDocument();
    });

    // Try to add duplicate project
    fireEvent.click(addButton);
    const newInput = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(newInput, { target: { value: 'Test Project' } });
    const newForm = screen.getByRole('form');
    const newSubmitButton = within(newForm).getByRole('button', { name: /add project/i });
    fireEvent.click(newSubmitButton);

    // Check for error message
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        'A project with this name already exists'
      );
    });
  });

  it('allows editing project name to same name', async () => {
    // Create a variable to store our projects
    let projects: Array<{
      projectId: number;
      name: string;
      description: string;
      createdAt: string;
    }> = [];

    // Set up both database mocks to use the same projects array
    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockImplementation(
      async () => projects as unknown as Project[]
    );
    (mockDatabase.createProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (name: string) => {
        const newProject = {
          projectId: 1,
          name,
          description: '',
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
        };
        projects = [newProject];
        return newProject as unknown as Project;
      }
    );

    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 1 });

    // Mock the database context to use our mock
    (useDatabase as ReturnType<typeof vi.fn>).mockReturnValue({
      getAllProjects: mockDatabase.getAllProjects,
      createProject: mockDatabase.createProject,
      updateProject: mockDatabase.updateProject,
      deleteProject: mockDatabase.deleteProject,
      getSessions: mockDatabase.getSessions,
      getAllTags: mockDatabase.getAllTags,
      getTagsForProject: mockDatabase.getTagsForProject,
      setProjectTags: mockDatabase.setProjectTags,
    } as unknown as DatabaseContextType);

    render(<ProjectsPage />, { wrapper: TestProviders });

    // Wait for loading to finish
    await waitFor(() => {
      expect(screen.queryByText('Loading...')).not.toBeInTheDocument();
    });

    // Add a project
    const addButton = screen.getByRole('button', { name: /add project/i });
    fireEvent.click(addButton);
    const input = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(input, { target: { value: 'Test Project' } });
    const form = screen.getByRole('form');
    const submitButton = within(form).getByRole('button', { name: /add project/i });
    fireEvent.click(submitButton);

    // Wait for the project to appear
    await waitFor(() => {
      expect(screen.getByText('Test Project')).toBeInTheDocument();
    });

    // Edit the project
    const editButton = screen.getByRole('button', { name: /edit project/i });
    fireEvent.click(editButton);

    // Wait for edit modal to appear and submit with same name
    const editHeading = await screen.findByRole('heading', { name: /edit project/i });
    const editForm = editHeading.closest('form') as HTMLFormElement;
    const saveButton = within(editForm).getByRole('button', { name: /save changes/i });
    fireEvent.click(saveButton);

    // Check if project still exists
    expect(screen.getByText('Test Project')).toBeInTheDocument();
  });

  it('shows error when editing project to duplicate name', async () => {
    // Create a variable to store our projects
    let projects: Array<{
      projectId: number;
      name: string;
      description: string;
      createdAt: string;
    }> = [];

    // Set up both database mocks to use the same projects array
    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockImplementation(
      async () => projects as unknown as Project[]
    );
    (mockDatabase.createProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (name: string) => {
        const newProject = {
          projectId: projects.length + 1,
          name,
          description: '',
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
        };
        projects = [...projects, newProject];
        return newProject as unknown as Project;
      }
    );

    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 1 });

    // Mock the database context to use our mock
    (useDatabase as ReturnType<typeof vi.fn>).mockReturnValue({
      getAllProjects: mockDatabase.getAllProjects,
      createProject: mockDatabase.createProject,
      updateProject: mockDatabase.updateProject,
      deleteProject: mockDatabase.deleteProject,
      getSessions: mockDatabase.getSessions,
      getAllTags: mockDatabase.getAllTags,
      getTagsForProject: mockDatabase.getTagsForProject,
      setProjectTags: mockDatabase.setProjectTags,
    } as unknown as DatabaseContextType);

    render(<ProjectsPage />, { wrapper: TestProviders });

    // Wait for loading to finish
    await waitFor(() => {
      expect(screen.queryByText('Loading...')).not.toBeInTheDocument();
    });

    // Add first project
    const addButton = screen.getByRole('button', { name: /add project/i });
    fireEvent.click(addButton);
    const input = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(input, { target: { value: 'Project One' } });
    const form = screen.getByRole('form');
    const submitButton = within(form).getByRole('button', { name: /add project/i });
    fireEvent.click(submitButton);

    // Wait for first project to appear
    await waitFor(() => {
      expect(screen.getByText('Project One')).toBeInTheDocument();
    });

    // Add second project
    fireEvent.click(addButton);
    const input2 = screen.getByRole('textbox', { name: /project name/i });
    fireEvent.change(input2, { target: { value: 'Project Two' } });
    const form2 = screen.getByRole('form');
    const submitButton2 = within(form2).getByRole('button', { name: /add project/i });
    fireEvent.click(submitButton2);

    // Wait for second project to appear
    await waitFor(() => {
      expect(screen.getByText('Project Two')).toBeInTheDocument();
    });

    // Try to edit second project to first project's name
    const editButtons = screen.getAllByRole('button', { name: /edit project/i });
    fireEvent.click(editButtons[1]); // Click edit on second project

    const editHeading = await screen.findByRole('heading', { name: /edit project/i });
    const editForm = editHeading.closest('form') as HTMLFormElement;
    // The modal fills in the name in an effect; typing before it runs gets overwritten
    const editInput = await screen.findByDisplayValue('Project Two');
    fireEvent.change(editInput, { target: { value: 'Project One' } });
    const saveButton = within(editForm).getByRole('button', { name: /save changes/i });
    fireEvent.click(saveButton);

    // Check for error message
    expect(screen.getByRole('alert')).toHaveTextContent('A project with this name already exists');
  });

  it('fetches projects on mount', async () => {
    // Set up the mock projects context with our test projects
    const mockProjectsContext = useProjects();
    mockProjectsContext.projects = [
      {
        projectId: 1,
        name: 'Project 1',
        description: '',
        createdAt: new Date(),
        updatedAt: new Date(),
      },
      {
        projectId: 2,
        name: 'Project 2',
        description: '',
        createdAt: new Date(),
        updatedAt: new Date(),
      },
    ];
    mockProjectsContext.isLoading = false;
    mockProjectsContext.error = null;

    render(<ProjectsPage />, { wrapper: TestProviders });

    await waitFor(() => {
      expect(screen.getByText('Project 1')).toBeInTheDocument();
      expect(screen.getByText('Project 2')).toBeInTheDocument();
    });
  });

  it('displays tags on project cards', async () => {
    const mockProjectsContext = useProjects();
    mockProjectsContext.projects = [
      {
        projectId: 1,
        name: 'Project 1',
        description: '',
        createdAt: new Date(),
        updatedAt: new Date(),
      },
      {
        projectId: 2,
        name: 'Project 2',
        description: '',
        createdAt: new Date(),
        updatedAt: new Date(),
      },
    ];
    mockProjectsContext.isLoading = false;
    mockProjectsContext.error = null;

    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockResolvedValue(
      mockProjectsContext.projects as unknown as Project[]
    );

    (mockDatabase.getTagsForProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (projectId: number) => {
        if (projectId === 1) {
          return [
            {
              id: 1,
              name: 'Frontend',
              color: '#007bff',
              createdAt: new Date(),
              updatedAt: new Date(),
            },
          ];
        }
        if (projectId === 2) {
          return [
            {
              id: 2,
              name: 'Backend',
              color: '#22c55e',
              createdAt: new Date(),
              updatedAt: new Date(),
            },
          ];
        }
        return [];
      }
    );

    render(<ProjectsPage />, { wrapper: TestProviders });

    await waitFor(() => {
      const card1 = screen.getByTestId('project-card-1');
      const card2 = screen.getByTestId('project-card-2');
      expect(within(card1).getByText('Frontend')).toBeInTheDocument();
      expect(within(card2).getByText('Backend')).toBeInTheDocument();
    });
  });

  it('updates project tags when editing a project', async () => {
    const availableTags = [
      { id: 1, name: 'Frontend', color: '#007bff', createdAt: new Date(), updatedAt: new Date() },
      { id: 2, name: 'Backend', color: '#22c55e', createdAt: new Date(), updatedAt: new Date() },
    ];

    (mockDatabase.getAllTags as ReturnType<typeof vi.fn>).mockResolvedValue(availableTags);

    const project: Project = {
      projectId: 1,
      name: 'Tagged Project',
      description: '',
      color: undefined,
      createdAt: new Date(),
      updatedAt: new Date(),
    };

    const mockProjectsContext = useProjects();
    mockProjectsContext.projects = [project];
    mockProjectsContext.isLoading = false;
    mockProjectsContext.error = null;

    (mockDatabase.getAllProjects as ReturnType<typeof vi.fn>).mockResolvedValue([
      project,
    ] as unknown as Project[]);

    (mockDatabase.getTagsForProject as ReturnType<typeof vi.fn>).mockResolvedValue([
      { id: 1, name: 'Frontend', color: '#007bff', createdAt: new Date(), updatedAt: new Date() },
    ]);

    (mockDatabase.updateProject as ReturnType<typeof vi.fn>).mockImplementation(
      async (projectId: number, name: string) =>
        ({
          projectId,
          name,
          description: '',
          color: undefined,
          createdAt: project.createdAt,
          updatedAt: new Date(),
        }) as Project
    );

    (mockDatabase.setProjectTags as ReturnType<typeof vi.fn>).mockResolvedValue({ changes: 2 });

    (useDatabase as ReturnType<typeof vi.fn>).mockReturnValue({
      getAllProjects: mockDatabase.getAllProjects,
      createProject: mockDatabase.createProject,
      updateProject: mockDatabase.updateProject,
      deleteProject: mockDatabase.deleteProject,
      getSessions: mockDatabase.getSessions,
      getAllTags: mockDatabase.getAllTags,
      getTagsForProject: mockDatabase.getTagsForProject,
      setProjectTags: mockDatabase.setProjectTags,
    } as unknown as DatabaseContextType);

    render(<ProjectsPage />, { wrapper: TestProviders });

    await waitFor(() => {
      expect(screen.getByText('Tagged Project')).toBeInTheDocument();
    });

    // Card tags load in an effect after the name renders
    const card = screen.getByTestId('project-card-1');
    expect(await within(card).findByText('Frontend')).toBeInTheDocument();

    // Open edit modal
    const editButton = within(card).getByRole('button', { name: /edit project/i });
    fireEvent.click(editButton);

    const editHeading = await screen.findByRole('heading', { name: /edit project/i });
    const editForm = editHeading.closest('form') as HTMLFormElement;
    // The modal fills in name and tags in one effect; a click before it runs gets overwritten
    await screen.findByDisplayValue('Tagged Project');

    // Select an additional tag
    const backendChip = screen.getByText('Backend');
    fireEvent.click(backendChip);

    const saveButton = within(editForm).getByRole('button', { name: /save changes/i });
    fireEvent.click(saveButton);

    await waitFor(() => {
      expect(mockDatabase.setProjectTags).toHaveBeenCalledWith(1, [1, 2]);
    });
  });
});

describe('Project Stats', () => {
  it('shows stats when expanded', async () => {
    // Configure projects via the ProjectsContext instead of using the add modal
    const mockProjectsContext = useProjects();
    mockProjectsContext.projects = [
      {
        projectId: 1,
        name: 'Stats Project',
        description: '',
        createdAt: new Date(),
        updatedAt: new Date(),
      },
    ];
    mockProjectsContext.isLoading = false;
    mockProjectsContext.error = null;

    render(<ProjectsPage />, { wrapper: TestProviders });

    await waitFor(() => {
      expect(screen.getByText('Stats Project')).toBeInTheDocument();
    });

    // Find the project card and get the toggle button within it
    const toggleButton = screen
      .getAllByRole('button')
      .find(btn => btn.textContent === '▶' || btn.textContent === '▼') as HTMLButtonElement;
    if (!toggleButton) {
      throw new Error('Stats toggle button not found');
    }
    expect(toggleButton).toHaveTextContent('▶');
    fireEvent.click(toggleButton);
    expect(toggleButton).toHaveTextContent('▼');

    // Check if stats are displayed
    const statsSection = screen.getByTestId(/stats-section-/);
    expect(within(statsSection).getByText('Total Time:')).toBeInTheDocument();
    expect(within(statsSection).getByText('0s')).toBeInTheDocument();
    expect(within(statsSection).getByText('Sessions:')).toBeInTheDocument();
    expect(within(statsSection).getByText('0')).toBeInTheDocument();
  });

  it('hides stats when collapsed', async () => {
    // Configure a single project in the ProjectsContext
    const mockProjectsContext = useProjects();
    mockProjectsContext.projects = [
      {
        projectId: 1,
        name: 'Stats Project',
        description: '',
        createdAt: new Date(),
        updatedAt: new Date(),
      },
    ];
    mockProjectsContext.isLoading = false;
    mockProjectsContext.error = null;

    render(<ProjectsPage />, { wrapper: TestProviders });

    await waitFor(() => {
      expect(screen.getByText('Stats Project')).toBeInTheDocument();
    });

    // Find and click the stats toggle button
    const toggleButton = screen
      .getAllByRole('button')
      .find(btn => btn.textContent === '▶' || btn.textContent === '▼') as HTMLButtonElement;
    if (!toggleButton) {
      throw new Error('Stats toggle button not found');
    }

    // Check initial state (collapsed)
    expect(toggleButton).toHaveTextContent('▶');

    // Click to expand
    fireEvent.click(toggleButton);
    expect(toggleButton).toHaveTextContent('▼');

    // Click to collapse
    fireEvent.click(toggleButton);
    expect(toggleButton).toHaveTextContent('▶');
  });

  it('shows zero time for new projects', async () => {
    // Create a new project
    const newProject = {
      projectId: 1,
      name: 'New Project',
      description: '',
      createdAt: new Date(),
      updatedAt: new Date(),
    };

    // Mock the useProjects hook to return our project
    (useProjects as ReturnType<typeof vi.fn>).mockReturnValue({
      projects: [newProject],
      isLoading: false,
      error: null,
      refreshProjects: vi.fn().mockResolvedValue(undefined),
    });

    const { debug } = render(<ProjectsPage />, { wrapper: TestProviders });

    // Wait for the new project to appear
    const newProjectTitle = screen.getByText('New Project');
    await waitFor(() => {
      expect(newProjectTitle).toBeInTheDocument();
    });

    // Expand stats
    expect(newProjectTitle).toBeInTheDocument();
    const toggleButton = screen
      .getAllByRole('button')
      .find(btn => btn.textContent === '▶' || btn.textContent === '▼') as HTMLButtonElement;
    fireEvent.click(toggleButton);
    debug();
    // Check if zero stats are displayed
    const statsSection = screen.getByTestId('stats-section-1');
    expect(statsSection).toBeInTheDocument();

    expect(within(statsSection as HTMLElement).getByText('Total Time:')).toBeInTheDocument();
    expect(within(statsSection as HTMLElement).getByText('0s')).toBeInTheDocument();
    expect(within(statsSection as HTMLElement).getByText('Sessions:')).toBeInTheDocument();
    expect(within(statsSection as HTMLElement).getByText('0')).toBeInTheDocument();
  });
});
