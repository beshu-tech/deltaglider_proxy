import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ConfigProvider } from 'antd';
import Dropdown from '../components/KeyboardDropdown';
import { describe, expect, test } from 'vitest';
import { renderWithQuery } from '../test/render';
import { POPUP_CONFIG, popupContainer } from '../popupRoot';

describe('the popup region', () => {
  test('one labelled region in the body, made once', () => {
    const root = popupContainer();
    expect(popupContainer()).toBe(root);
    expect(root.parentElement).toBe(document.body);
    expect(root).toHaveAttribute('role', 'region');
    expect(within(document.body).getAllByRole('region', { name: 'Pop-ups' })).toHaveLength(1);
  });

  test('an open AntD menu mounts inside it', async () => {
    renderWithQuery(
      <ConfigProvider {...POPUP_CONFIG}>
        <Dropdown trigger={['click']} menu={{ items: [{ key: 'a', label: 'Rename' }] }}>
          <button type="button">Actions</button>
        </Dropdown>
      </ConfigProvider>,
    );
    await userEvent.click(screen.getByRole('button', { name: 'Actions' }));
    const item = await screen.findByRole('menuitem', { name: 'Rename' });
    expect(item.closest('[role="region"]')).toBe(popupContainer());
  });
});
